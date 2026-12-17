import 'package:material_ui/material_ui.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/session.dart';
import 'sync_engine.dart';

/// 任务卡的「版本历史」弹窗：看 / 恢复 / 删除 NAS 端的历史版本。
///
/// 版本库只保护 NAS 侧（本机被覆盖的文件有回收站兜底），所以这里列的全是
/// 「远端文件被覆盖 / 删除之前的旧内容」。恢复会把当前内容再存一版——
/// 恢复错了还能退回来。
Future<void> showSyncVersionDialog(
  BuildContext context, {
  required SyncTask task,
}) {
  return showDialog<void>(
    context: context,
    builder: (_) => _VersionDialog(task: task),
  );
}

class _VersionDialog extends StatefulWidget {
  const _VersionDialog({required this.task});

  final SyncTask task;

  @override
  State<_VersionDialog> createState() => _VersionDialogState();
}

class _VersionDialogState extends State<_VersionDialog> {
  final TextEditingController _search = TextEditingController();
  List<Map<String, dynamic>> _items = const [];
  int _count = 0;
  int _bytes = 0;
  bool _loading = true;
  String? _error;
  String? _next;

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _search.dispose();
    super.dispose();
  }

  Future<void> _load({bool append = false}) async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final res = await ApiSession.instance.client.syncVersionList(
        taskId: widget.task.id,
        q: _search.text.trim().isEmpty ? null : _search.text.trim(),
        limit: '50',
        cursor: append ? _next : null,
      );
      final list = (res['items'] as List?) ?? const [];
      final usage = res['usage'] as Map?;
      if (!mounted) return;
      setState(() {
        final incoming = list
            .whereType<Map>()
            .map((e) => Map<String, dynamic>.from(e))
            .toList();
        _items = append ? [..._items, ...incoming] : incoming;
        _count = (usage?['count'] as num?)?.toInt() ?? 0;
        _bytes = (usage?['bytes'] as num?)?.toInt() ?? 0;
        _next = res['next'] as String?;
        _loading = false;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _loading = false;
        _error = e.toString().replaceFirst('ApiError', '').trim();
      });
    }
  }

  Future<void> _restore(Map<String, dynamic> item) async {
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text(tr('sync.version.restoreTitle')),
        content: Text(
          tr('sync.version.restoreConfirm', {
            'path': '${item['path'] ?? ''}',
          }),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx, false),
            child: Text(tr('common.cancel')),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, true),
            child: Text(tr('sync.version.restore')),
          ),
        ],
      ),
    );
    if (ok != true || !mounted) return;
    try {
      await ApiSession.instance.client.syncVersionRestore(
        taskId: widget.task.id,
        body: <String, dynamic>{'id': '${item['id']}'},
      );
      if (!mounted) return;
      _toast(tr('sync.version.restored'));
      await _load();
    } catch (e) {
      if (!mounted) return;
      _toast(e.toString().replaceFirst('ApiError', '').trim());
    }
  }

  Future<void> _delete(List<String> ids) async {
    if (ids.isEmpty) return;
    try {
      await ApiSession.instance.client.syncVersionDelete(
        taskId: widget.task.id,
        body: <String, dynamic>{'ids': ids},
      );
      if (!mounted) return;
      await _load();
    } catch (e) {
      if (!mounted) return;
      _toast(e.toString().replaceFirst('ApiError', '').trim());
    }
  }

  Future<void> _clear() async {
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text(tr('sync.version.clear')),
        content: Text(tr('sync.version.clearConfirm')),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx, false),
            child: Text(tr('common.cancel')),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, true),
            child: Text(tr('sync.version.clear')),
          ),
        ],
      ),
    );
    if (ok != true || !mounted) return;
    try {
      await ApiSession.instance.client.syncVersionClear(
        taskId: widget.task.id,
      );
      if (!mounted) return;
      _toast(tr('sync.version.clearDone'));
      await _load();
    } catch (e) {
      if (!mounted) return;
      _toast(e.toString().replaceFirst('ApiError', '').trim());
    }
  }

  void _toast(String text) {
    ScaffoldMessenger.maybeOf(context)?.showSnackBar(
      SnackBar(content: Text(text)),
    );
  }

  static String _size(int bytes) {
    if (bytes < 1024) return '$bytes B';
    if (bytes < 1024 * 1024) return '${(bytes / 1024).toStringAsFixed(1)} KB';
    if (bytes < 1024 * 1024 * 1024) {
      return '${(bytes / 1024 / 1024).toStringAsFixed(1)} MB';
    }
    return '${(bytes / 1024 / 1024 / 1024).toStringAsFixed(2)} GB';
  }

  /// 服务端 createdAt 是毫秒时间戳
  static String _time(int ms) {
    final d = DateTime.fromMillisecondsSinceEpoch(ms);
    String two(int v) => v.toString().padLeft(2, '0');
    return '${d.year}-${two(d.month)}-${two(d.day)} ${two(d.hour)}:${two(d.minute)}';
  }

  Widget _body(BuildContext context) {
    if (_loading && _items.isEmpty) {
      return const Center(
        child: SizedBox(
          width: 22,
          height: 22,
          child: CircularProgressIndicator(strokeWidth: 2),
        ),
      );
    }
    if (_error != null) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(NasTokens.spaceMd),
          child: Text(
            _error!,
            textAlign: TextAlign.center,
            style: TextStyle(
              fontSize: NasTokens.fontCaption,
              color: context.nasDanger,
            ),
          ),
        ),
      );
    }
    if (_items.isEmpty) {
      return Center(
        child: Text(
          tr('sync.version.empty'),
          style: TextStyle(
            fontSize: NasTokens.fontCaption,
            color: context.nasTextSecondary,
          ),
        ),
      );
    }
    final scheme = Theme.of(context).colorScheme;
    return ListView.separated(
      itemCount: _items.length + (_next == null ? 0 : 1),
      separatorBuilder: (_, _) => Divider(
        height: 1,
        color: scheme.outlineVariant,
      ),
      itemBuilder: (ctx, i) {
        if (i >= _items.length) {
          return ListTile(
            dense: true,
            title: Text(
              tr('common.more'),
              style: const TextStyle(fontSize: NasTokens.fontCaption),
            ),
            onTap: () => _load(append: true),
          );
        }
        final item = _items[i];
        final reason = '${item['reason'] ?? ''}';
        final isDelete = reason == 'delete';
        return ListTile(
          dense: true,
          leading: Icon(
            isDelete ? Icons.delete_outline : Icons.history,
            size: 20,
            color: isDelete ? scheme.error : scheme.primary,
          ),
          title: Text(
            '${item['path'] ?? ''}',
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
          ),
          subtitle: Text(
            '${_time((item['createdAt'] as num?)?.toInt() ?? 0)} · '
            '${_size((item['size'] as num?)?.toInt() ?? 0)} · '
            '${isDelete ? tr('sync.version.reasonDelete') : tr('sync.version.reasonOverwrite')}',
            style: TextStyle(
              fontSize: NasTokens.fontMicro,
              color: context.nasTextSecondary,
            ),
          ),
          trailing: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              IconButton(
                tooltip: tr('sync.version.restore'),
                onPressed: () => _restore(item),
                icon: const Icon(Icons.restore, size: 18),
              ),
              IconButton(
                tooltip: tr('sync.version.delete'),
                onPressed: () => _delete(['${item['id']}']),
                icon: const Icon(Icons.close, size: 18),
              ),
            ],
          ),
        );
      },
    );
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return AlertDialog(
      title: Text(tr('sync.version.history')),
      content: SizedBox(
        width: 680,
        height: 480,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Text(
              tr('sync.version.usage', {
                'count': '$_count',
                'size': _size(_bytes),
              }),
              style: TextStyle(
                fontSize: NasTokens.fontCaption,
                color: context.nasTextSecondary,
              ),
            ),
            const SizedBox(height: NasTokens.spaceXs),
            TextField(
              controller: _search,
              decoration: InputDecoration(
                hintText: tr('sync.version.search'),
                prefixIcon: const Icon(Icons.search, size: 18),
                isDense: true,
              ),
              onSubmitted: (_) => _load(),
            ),
            const SizedBox(height: NasTokens.spaceXs),
            Divider(height: 1, color: scheme.outlineVariant),
            Expanded(child: _body(context)),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: _items.isEmpty ? null : _clear,
          child: Text(tr('sync.version.clear')),
        ),
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: Text(tr('common.close')),
        ),
      ],
    );
  }
}
