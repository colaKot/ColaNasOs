import 'dart:async';
import 'dart:convert';

import 'package:file_selector/file_selector.dart';
import 'package:material_ui/material_ui.dart';
import '../../shell/app_widgets.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/display_labels.dart';
import '../../core/photo_upload.dart';
import '../../core/session.dart';
import '../../core/task_poll.dart';
import 'folder_picker.dart';
import 'photo_preview_settings_page.dart';

/// 相册来源：一个用户一个相册库，但**可以有多个来源目录**。
///
/// 每个来源就是 `photo_libraries` 里的一行（同 owner），时间轴/统计天然按 owner 聚合。
/// 「设置 → 来源」的卡片式布局：一张卡一个目录 + 刷新/删除，
/// 末尾一张「添加来源目录」卡片，点开是文件夹选择窗。
class PhotoSourcePage extends StatefulWidget {
  const PhotoSourcePage({super.key});

  @override
  State<PhotoSourcePage> createState() => _PhotoSourcePageState();
}

class _PhotoSourcePageState extends State<PhotoSourcePage> {
  bool _loading = true;
  bool _busy = false;
  /// 扫描任务进行中。与 [_busy] 分开：扫描几分钟起，不能把上传 / 删除
  /// 一起锁死，只需要挡住「再点一次扫描」。
  bool _scanning = false;
  String? _error;
  List<PhotoLibraryItem> _sources = const [];

  /// 扫描策略（自动监视 / 周期校验 / 跳过隐藏文件）
  PhotoScanPolicy? _policy;

  /// 外部描述待导入：有来源目录下存在 `.colanas_ai/captions.jsonl` 时显示导入按钮。
  int _captionSources = 0;
  int _captionLines = 0;
  bool _importing = false;

  @override
  void initState() {
    super.initState();
    _load();
    _loadPolicy();
    _loadCaptionInbox();
  }

  Future<void> _load() async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final res = await ApiSession.instance.client.photoLibraryList();
      if (!mounted) return;
      setState(() {
        _sources = res.items;
        _loading = false;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _error = e.toString();
        _loading = false;
      });
    }
  }

  Future<void> _scan({String? libraryId}) async {
    if (_scanning) return;
    setState(() => _scanning = true);
    final messenger = ScaffoldMessenger.of(context);
    try {
      // 必须走异步任务（/photo/scan/task）：全库扫描几分钟起，同步接口
      // 必然撞传输层的 30s 超时 —— 用户只看到「超时」，服务端其实还在跑，
      // 于是再点一次（2026-11-27 反馈：点「全部扫描」只有超时、没进度）。
      //
      // 不带 force：这个按钮的语义是「扫出新增 / 变更的照片」。已索引且
      // size/mtime 没变的文件直接跳过；全量重读 EXIF 属于重建索引，
      // 不该由日常扫描承担（那正是它以前慢到超时的原因）。
      final queued = await ApiSession.instance.client.photoScanTask(
        body: PhotoScanBody(libraryId: libraryId),
      );
      if (!mounted) return;
      NasSnack.showOn(messenger, tr('photo.scanQueued'));

      final task = await waitTask(queued.taskId);
      if (!mounted) return;
      if (task == null) {
        NasSnack.showOn(messenger, tr('photo.scanTimeout'));
        return;
      }
      if ('${task['state']}' != 'done') {
        NasSnack.showOn(
          messenger,
          errorMessageOf(task['error'] ?? task['state']),
        );
        return;
      }
      await _load();
      if (!mounted) return;
      NasSnack.showOn(messenger, tr('photo.scanFinished'));
    } catch (e) {
      NasSnack.showOn(messenger, tr('common.scanFailed', {'error': '$e'}));
    } finally {
      if (mounted) setState(() => _scanning = false);
    }
  }

  Future<void> _add() async {
    final picked = await showDialog<String>(
      context: context,
      builder: (_) => const FolderPickerDialog(),
    );
    if (picked == null || picked.isEmpty) return;
    final name = picked.split('/').last;
    try {
      final created = await ApiSession.instance.client.photoLibraryCreate(
        body: PhotoLibraryCreateBody(name: name.isEmpty ? picked : name, path: picked),
      );
      if (!mounted) return;
      // 同源目录复用：别的账号已经扫过这个目录，缩略图 / 人脸 / 场景 / 活动都现成，
      // 直接可看，不能再触发一次扫描。
      NasSnack.show(
        context,
        tr(created.shared ? 'photo.source.sharedAdded' : 'photo.source.added'),
      );
      await _load();
      // 不 await：新库首次扫描可能要几分钟，别把「添加来源」卡在这里
      if (!created.shared) unawaited(_scan(libraryId: created.id));
    } catch (e) {
      if (!mounted) return;
      final text = e.toString();
      NasSnack.show(context, 
            text.contains('409') || text.contains('UNIQUE')
                ? tr('photo.source.exists')
                : text,
          );
    }
  }

  Future<void> _remove(PhotoLibraryItem item) async {
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text(tr('photo.source.remove')),
        content: Text(item.path),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx, false),
            child: Text(tr('common.cancel')),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, true),
            child: Text(tr('common.delete')),
          ),
        ],
      ),
    );
    if (ok != true) return;
    try {
      await ApiSession.instance.client.photoLibraryRemove(
        body: PhotoLibraryRemoveBody(id: item.id),
      );
      await _load();
    } catch (e) {
      if (!mounted) return;
      NasSnack.show(context, e.toString());
    }
  }


  Future<void> _loadPolicy() async {
    try {
      final policy = await ApiSession.instance.client.photoScanPolicy();
      if (!mounted) return;
      setState(() => _policy = policy);
    } catch (_) {
      // 策略读取失败不影响来源列表
    }
  }

  /// 隐藏接口：各来源目录下 captions.jsonl 的存在与行数。
  /// 有文件才显示「导入描述」按钮——没有文件时不该让用户看到一个点了没用的按钮。
  Future<void> _loadCaptionInbox() async {
    try {
      final client = ApiSession.instance.client;
      final token = ApiSession.instance.token;
      final res = await client.transport.send(
        'GET',
        Uri.parse('${client.baseUrl}/api/v1/photo/captions/inbox'),
        headers: <String, String>{
          'content-type': 'application/json',
          if (token != null && token.isNotEmpty) 'authorization': 'Bearer $token',
        },
      );
      final data = res.json;
      if (!mounted || data is! Map) return;
      final items = data['items'];
      setState(() {
        _captionSources = items is List ? items.length : 0;
        _captionLines = (data['totalLines'] as num?)?.toInt() ?? 0;
      });
    } catch (_) {
      // 读取失败就当作没有待导入描述
    }
  }

  Future<void> _importCaptions() async {
    if (_importing) return;
    setState(() => _importing = true);
    final messenger = ScaffoldMessenger.of(context);
    try {
      final client = ApiSession.instance.client;
      final token = ApiSession.instance.token;
      // 必须带一个空 JSON 体：服务端按 content-type: application/json 解析，
      // 只给头不给体时 Fastify 直接 400（「Body cannot be empty…」），
      // 客户端看到的就只有「点了没反应」。
      final res = await client.transport.send(
        'POST',
        Uri.parse('${client.baseUrl}/api/v1/photo/captions/import'),
        headers: <String, String>{
          'content-type': 'application/json',
          if (token != null && token.isNotEmpty) 'authorization': 'Bearer $token',
        },
        body: utf8.encode('{}'),
      );
      if (!res.isOk) {
        throw StateError('HTTP ${res.statusCode}: ${res.text}');
      }
      final data = res.json;
      final map = data is Map ? data : const <String, dynamic>{};
      final matched = (map['matched'] as num?)?.toInt() ?? 0;
      final unmatched = (map['unmatched'] as num?)?.toInt() ?? 0;
      final invalid = (map['invalid'] as num?)?.toInt() ?? 0;
      final libraries = (map['libraries'] as num?)?.toInt() ?? 0;
      final labels = map['labels'] is Map ? map['labels'] as Map : const {};
      final labelPhotos = (labels['photos'] as num?)?.toInt() ?? 0;
      final labelScenes = (labels['scenes'] as num?)?.toInt() ?? 0;
      final labelTags = (labels['sceneTags'] as num?)?.toInt() ?? 0;
      final labelActivities = (labels['activities'] as num?)?.toInt() ?? 0;
      final backupBatch = '${labels['backupBatch'] ?? ''}';
      if (!mounted) return;
      // 导入会写 photo_captions（描述 + 标签），并按 tags/activity 替换场景 / 活动标签；
      // 替换前整批备份，对话框里给出批次号，人物标签不受影响。
      await showDialog<void>(
        context: context,
        builder: (ctx) => AlertDialog(
          title: Text(tr('photo.captions.reportTitle')),
          content: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              if (libraries == 0) ...[
                Text(tr('photo.captions.reportEmpty')),
              ] else ...[
                Text(tr('photo.captions.reportMatched', {'matched': '$matched'})),
                if (unmatched > 0)
                  Text(tr('photo.captions.reportUnmatched', {'unmatched': '$unmatched'})),
                if (invalid > 0)
                  Text(tr('photo.captions.reportInvalid', {'invalid': '$invalid'})),
                if (labelPhotos > 0)
                  Text(tr('photo.captions.reportLabels', {
                    'photos': '$labelPhotos',
                    'scene': '$labelScenes',
                    'tags': '$labelTags',
                    'activity': '$labelActivities',
                  })),
                if (backupBatch.isNotEmpty)
                  Text(
                    tr('photo.captions.reportBackup', {'batch': backupBatch}),
                    style: TextStyle(
                      fontSize: NasTokens.fontCaption,
                      color: context.nasTextSecondary,
                    ),
                  ),
              ],
              const SizedBox(height: NasTokens.spaceSm),
              Text(
                tr('photo.captions.reportSafe'),
                style: TextStyle(
                  fontSize: NasTokens.fontCaption,
                  color: context.nasTextSecondary,
                ),
              ),
            ],
          ),
          actions: [
            TextButton(
              onPressed: () => Navigator.of(ctx).pop(),
              child: Text(tr('common.ok')),
            ),
          ],
        ),
      );
      await _loadCaptionInbox();
    } catch (e) {
      if (!mounted) return;
      NasSnack.showOn(
        messenger,
        tr('photo.captions.importFailed', {'error': '$e'}),
        error: true,
      );
    } finally {
      if (mounted) setState(() => _importing = false);
    }
  }

  Future<void> _savePolicy({
    bool? autoWatch,
    int? verifyHours,
    bool? skipHidden,
  }) async {
    if (_busy) return;
    setState(() => _busy = true);
    try {
      final policy = await ApiSession.instance.client.photoScanPolicySet(
        body: PhotoScanPolicyUpdateBody(
          autoWatch: autoWatch,
          verifyHours: verifyHours,
          skipHidden: skipHidden,
        ),
      );
      if (!mounted) return;
      setState(() => _policy = policy);
    } catch (e) {
      if (!mounted) return;
      NasSnack.show(context, tr('photo.source.savePolicyFailed', {'error': '$e'}), error: true);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Widget _policyCard() {
    final policy = _policy;
    if (policy == null) return const SizedBox.shrink();
    const hours = [0, 1, 6, 24, 168];
    return Padding(
      padding: const EdgeInsets.fromLTRB(
        NasTokens.spaceLg,
        NasTokens.spaceSm,
        NasTokens.spaceLg,
        0,
      ),
      child: NasCard(
        padding: const EdgeInsets.symmetric(
          horizontal: NasTokens.spaceMd,
          vertical: NasTokens.spaceXs,
        ),
        child: Column(
          children: [
            Row(
              children: [
                Expanded(
                  child: Text(
                    tr('photo.scan.autoWatch'),
                    style: TextStyle(fontSize: NasTokens.fontCaption),
                  ),
                ),
                Switch(
                  value: policy.autoWatch,
                  onChanged: _busy ? null : (v) => _savePolicy(autoWatch: v),
                ),
              ],
            ),
            Row(
              children: [
                Expanded(
                  child: Text(
                    tr('photo.scan.verify'),
                    style: TextStyle(fontSize: NasTokens.fontCaption),
                  ),
                ),
                NasDropdown<int>(
                  value: hours.contains(policy.verifyHours)
                      ? policy.verifyHours
                      : 6,
                  items: [
                    for (final h in hours)
                      DropdownMenuItem(
                        value: h,
                        child: Text(h == 0 ? tr('photo.scan.off') : '$h'),
                      ),
                  ],
                  onChanged: _busy ? null : (v) => _savePolicy(verifyHours: v),
                ),
              ],
            ),
            Row(
              children: [
                Expanded(
                  child: Text(
                    tr('photo.scan.skipHidden'),
                    style: TextStyle(fontSize: NasTokens.fontCaption),
                  ),
                ),
                Switch(
                  value: policy.skipHidden,
                  onChanged: _busy ? null : (v) => _savePolicy(skipHidden: v),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }


  /// 外部描述待导入提示（扫描按钮下方）。没有 captions.jsonl 时整块不渲染。
  Widget _captionInboxCard() {
    if (_captionSources == 0 || _captionLines == 0) return const SizedBox.shrink();
    return Padding(
      padding: const EdgeInsets.fromLTRB(
        NasTokens.spaceLg,
        NasTokens.spaceSm,
        NasTokens.spaceLg,
        0,
      ),
      child: NasCard(
        padding: const EdgeInsets.symmetric(
          horizontal: NasTokens.spaceMd,
          vertical: NasTokens.spaceXs,
        ),
        child: Row(
          children: [
            const Icon(Icons.subtitles_outlined, size: 18),
            const SizedBox(width: NasTokens.spaceXs),
            Expanded(
              child: Text(
                tr('photo.captions.inboxHint', {
                  'sources': '$_captionSources',
                  'lines': '$_captionLines',
                }),
                style: TextStyle(fontSize: NasTokens.fontCaption),
              ),
            ),
            FilledButton.icon(
              onPressed: _importing ? null : _importCaptions,
              icon: _importing
                  ? const SizedBox(
                      width: 16,
                      height: 16,
                      child: CircularProgressIndicator(strokeWidth: 2),
                    )
                  : const Icon(Icons.download_outlined, size: 18),
              label: Text(tr('photo.captions.importButton')),
            ),
          ],
        ),
      ),
    );
  }

  Future<void> _uploadPhotos() async {
    final lib = _sources.isEmpty ? null : _sources.first;
    if (lib == null) {
      NasSnack.show(context, tr('photo.upload.noSource'), error: true);
      return;
    }
    final files = await openFiles();
    if (files.isEmpty || !mounted) return;

    setState(() => _busy = true);
    var ok = 0;
    var failed = 0;
    for (final file in files) {
      try {
        final bytes = await file.readAsBytes();
        await PhotoUploader.upload(
          libraryId: lib.id,
          fileName: file.name,
          bytes: bytes,
        );
        ok += 1;
      } catch (_) {
        failed += 1;
      }
    }
    if (!mounted) return;
    setState(() => _busy = false);
    NasSnack.show(
      context,
      failed > 0
          ? tr('photo.upload.partial', {'ok': '$ok', 'failed': '$failed'})
          : tr('photo.upload.done', {'ok': '$ok'}),
      error: failed > 0,
    );
    await _load();
    await _loadPolicy();
  }

  @override
  Widget build(BuildContext context) {
    if (_loading) return const NasLoading();
    if (_error != null) return NasErrorState(message: _error!, onRetry: _load);
    // 来源列表 + 底部预览设置：整页可滚动，预览设置就在来源下面，
    // 不再单独占一个侧栏菜单项。
    return ListView(
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(
            NasTokens.spaceLg,
            NasTokens.spaceSm,
            NasTokens.spaceSm,
            0,
          ),
          child: Row(
            children: [
              Expanded(
                child: Text(
                  tr('photo.source.owner'),
                  style: TextStyle(
                    fontSize: NasTokens.fontCaption,
                    color: context.nasTextSecondary,
                  ),
                ),
              ),
              TextButton.icon(
                onPressed: _busy ? null : _uploadPhotos,
                icon: const Icon(Icons.upload_file_outlined, size: 18),
                label: Text(tr('photo.upload.button')),
              ),
              TextButton.icon(
                onPressed: _busy || _scanning ? null : () => _scan(),
                icon: _scanning
                    ? const SizedBox(
                        width: 16,
                        height: 16,
                        child: CircularProgressIndicator(strokeWidth: 2),
                      )
                    : const Icon(Icons.sync, size: 18),
                label: Text(tr('common.scanAll')),
              ),
            ],
          ),
        ),
        _captionInboxCard(),
        _policyCard(),
        GridView.builder(
          shrinkWrap: true,
          physics: const NeverScrollableScrollPhysics(),
          padding: const EdgeInsets.all(NasTokens.spaceLg),
            gridDelegate: const SliverGridDelegateWithMaxCrossAxisExtent(
              maxCrossAxisExtent: 420,
              mainAxisExtent: 132,
              mainAxisSpacing: NasTokens.spaceMd,
              crossAxisSpacing: NasTokens.spaceMd,
            ),
            itemCount: _sources.length + 1,
            itemBuilder: (context, i) {
              if (i == _sources.length) return _AddSourceCard(onTap: _add);
              final item = _sources[i];
              final hasPath = item.path.trim().isNotEmpty;
              return NasCard(
                padding: const EdgeInsets.all(NasTokens.spaceMd),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Row(
                      children: [
                        Container(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 6,
                            vertical: 2,
                          ),
                          decoration: BoxDecoration(
                            color: (hasPath ? Colors.green : Colors.orange)
                                .withValues(alpha: 0.16),
                            borderRadius: BorderRadius.circular(4),
                          ),
                          child: Text(
                            hasPath
                                ? tr('photo.source.available')
                                : tr('photo.source.unavailable'),
                            style: TextStyle(
                              fontSize: NasTokens.fontMicro,
                              color: hasPath ? Colors.green : Colors.orange,
                            ),
                          ),
                        ),
                        if (item.shared) ...[
                          const SizedBox(width: 4),
                          Container(
                            padding: const EdgeInsets.symmetric(
                              horizontal: 6,
                              vertical: 2,
                            ),
                            decoration: BoxDecoration(
                              color: Theme.of(context)
                                  .colorScheme
                                  .primary
                                  .withValues(alpha: 0.14),
                              borderRadius: BorderRadius.circular(4),
                            ),
                            child: Text(
                              tr('photo.source.shared'),
                              style: TextStyle(
                                fontSize: NasTokens.fontMicro,
                                color: Theme.of(context).colorScheme.primary,
                              ),
                            ),
                          ),
                        ],
                        const SizedBox(width: NasTokens.spaceXs),
                        Expanded(
                          child: Text(
                            hasPath ? item.path : item.name,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(
                              fontSize: NasTokens.fontBody,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                        ),
                        NasRefreshButton(
                          size: 18,
                          tooltip: tr('photo.source.refresh'),
                          onPressed: _busy || _scanning
                              ? null
                              : () => _scan(libraryId: item.id),
                        ),
                        IconButton(
                          tooltip: tr('photo.source.remove'),
                          icon: const Icon(Icons.delete_outline, size: 18),
                          onPressed: () => _remove(item),
                        ),
                      ],
                    ),
                    const SizedBox(height: NasTokens.spaceXs),
                    Text(
                      tr('photo.album.photoCount').replaceAll(
                        '{n}',
                        '${item.items}',
                      ),
                      style: TextStyle(
                        fontSize: NasTokens.fontCaption,
                        color: context.nasTextSecondary,
                      ),
                    ),
                  ],
                ),
              );
            },
        ),
        Padding(
          padding: const EdgeInsets.fromLTRB(
            NasTokens.spaceLg,
            0,
            NasTokens.spaceLg,
            NasTokens.spaceXl,
          ),
          child: const PhotoPreviewSettingsSection(),
        ),
      ],
    );
  }
}

class _AddSourceCard extends StatelessWidget {
  const _AddSourceCard({required this.onTap});

  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return InkWell(
      onTap: onTap,
      borderRadius: BorderRadius.circular(NasTokens.radiusMd),
      child: DottedBorderBox(
        child: Center(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Icon(Icons.add_circle_outline, size: 30, color: scheme.primary),
              const SizedBox(height: NasTokens.spaceXs),
              Text(
                tr('photo.source.add'),
                style: TextStyle(
                  fontSize: NasTokens.fontBody,
                  color: scheme.primary,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// 虚线边框容器：用 CustomPaint 画，避免各平台 BorderStyle 差异
class DottedBorderBox extends StatelessWidget {
  const DottedBorderBox({super.key, required this.child});

  final Widget child;

  @override
  Widget build(BuildContext context) {
    final color = Theme.of(context).colorScheme.outlineVariant;
    return CustomPaint(
      painter: _DottedPainter(color),
      child: child,
    );
  }
}

class _DottedPainter extends CustomPainter {
  _DottedPainter(this.color);

  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    final paint = Paint()
      ..color = color
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1;
    const r = Radius.circular(NasTokens.radiusMd);
    final path = Path()
      ..addRRect(
        RRect.fromRectAndRadius(
          Rect.fromLTWH(0.5, 0.5, size.width - 1, size.height - 1),
          r,
        ),
      );
    for (final metric in path.computeMetrics()) {
      var d = 0.0;
      while (d < metric.length) {
        final next = d + 6;
        canvas.drawPath(metric.extractPath(d, next), paint);
        d = next + 4;
      }
    }
  }

  @override
  bool shouldRepaint(covariant _DottedPainter oldDelegate) =>
      oldDelegate.color != color;
}

/// 文件夹选择：从盘符开始浏览本机目录（可跨盘、可逐级上溯），返回绝对路径。
