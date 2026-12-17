import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:nas_ui/nas_ui.dart';

import 'sync_engine.dart';
import 'sync_fs.dart';

/// 选择本机的同步目录。
///
/// 刻意和远端选择器（`sync_remote_dir_picker.dart`）长得一样：两端都是
/// 「我的电脑 → 盘符 → 逐层」，都有「新建文件夹」和每行「重命名」。
/// 以前本地走的是系统对话框（`getDirectoryPath`）—— 同一个功能两套交互，
/// 而且系统对话框里改不了名、也建不了目录（用户 2026-12-11 提的）。
///
/// 返回值是 POSIX 风格绝对路径（`D:/Photos`），根视图（未选目录）返回 null。
Future<String?> showSyncLocalDirPicker(
  BuildContext context, {
  String initialPath = '',
}) {
  return showDialog<String>(
    context: context,
    builder: (_) => _LocalDirDialog(initialPath: initialPath),
  );
}

/// `D:/x`、`C:\\x`、`/x` 都算绝对路径
bool _isAbsolute(String raw) {
  final t = raw.trim();
  if (t.startsWith('/') || t.startsWith('\\\\')) return true;
  return RegExp(r'^[a-zA-Z]:[\\/]').hasMatch(t);
}

class _LocalDirDialog extends StatefulWidget {
  const _LocalDirDialog({required this.initialPath});

  final String initialPath;

  @override
  State<_LocalDirDialog> createState() => _LocalDirDialogState();
}

class _LocalDirDialogState extends State<_LocalDirDialog> {
  /// 当前目录（POSIX 绝对路径）；根视图时为 null
  String? _path;

  List<SyncRootItem> _roots = const [];
  List<SyncDirNode> _dirs = const [];
  bool _loading = true;
  String? _error;

  SyncFs get _fs => SyncEngine.instance.fs;

  bool get _atRoots => _path == null;

  @override
  void initState() {
    super.initState();
    unawaited(_boot());
  }

  Future<void> _boot() async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final roots = await _fs.roots();
      if (!mounted) return;
      _roots = roots;
      final init = widget.initialPath.trim();
      if (init.isEmpty) {
        setState(() {
          _loading = false;
          _path = null;
        });
        return;
      }
      final abs = _isAbsolute(init)
          ? init.replaceAll('\\', '/').replaceAll(RegExp(r'/+$'), '')
          : joinAbs(await _fs.homeDir(), init);
      await _loadDir(abs, keepLoading: true);
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _loading = false;
        _error = _describe(e);
      });
    }
  }

  Future<void> _loadDir(String path, {bool keepLoading = false}) async {
    if (!keepLoading) {
      setState(() {
        _loading = true;
        _error = null;
      });
    }
    try {
      final dirs = await _fs.listFolders(path);
      if (!mounted) return;
      setState(() {
        _path = path;
        _dirs = dirs;
        _loading = false;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _loading = false;
        _error = _describe(e);
      });
    }
  }

  String _describe(Object e) {
    if (e is SyncFsError) {
      return switch (e.code) {
        'nameInvalid' => tr('sync.picker.nameInvalid'),
        'nameExists' => tr('sync.picker.nameExists'),
        'notFound' => tr('sync.picker.loadFailed', {
            'reason': e.toString(),
          }),
        'denied' => tr('sync.picker.loadFailed', {
            'reason': e.toString(),
          }),
        _ => e.toString(),
      };
    }
    return tr('sync.picker.loadFailed', {
      'reason': e.toString().replaceFirst('ApiError', '').trim(),
    });
  }

  void _backToRoots() {
    setState(() {
      _path = null;
      _dirs = const [];
      _error = null;
      _loading = false;
    });
  }

  IconData _rootIcon(SyncRootItem r) =>
      r.kind == 'home' ? Icons.folder_special_outlined : Icons.storage_outlined;

  /// 面包屑：我的电脑 / D: / Photos …
  Widget _crumbs(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final nodes = <Widget>[
      TextButton(
        onPressed: (_atRoots || _loading) ? null : _backToRoots,
        style: TextButton.styleFrom(
          padding: const EdgeInsets.symmetric(horizontal: NasTokens.spaceXs),
          minimumSize: Size.zero,
          tapTargetSize: MaterialTapTargetSize.shrinkWrap,
        ),
        child: Text(
          tr('sync.picker.computer'),
          style: TextStyle(
            fontSize: NasTokens.fontCaption,
            fontWeight: _atRoots ? FontWeight.w600 : FontWeight.w400,
            color: _atRoots ? scheme.onSurface : context.nasTextSecondary,
          ),
        ),
      ),
    ];

    final path = _path;
    if (path != null) {
      final parts = path.split('/').where((e) => e.isNotEmpty).toList();
      var acc = '';
      for (var i = 0; i < parts.length; i += 1) {
        acc = acc.isEmpty ? '${parts[i]}/' : joinAbs(acc, parts[i]);
        final target = acc;
        final isLast = i == parts.length - 1;
        nodes.add(
          Icon(Icons.chevron_right, size: 16, color: context.nasTextSecondary),
        );
        nodes.add(
          isLast
              ? Padding(
                  padding: const EdgeInsets.symmetric(
                    horizontal: NasTokens.spaceXs,
                    vertical: 4,
                  ),
                  child: Text(
                    parts[i],
                    style: TextStyle(
                      fontSize: NasTokens.fontCaption,
                      fontWeight: FontWeight.w600,
                      color: scheme.onSurface,
                    ),
                  ),
                )
              : TextButton(
                  onPressed: _loading ? null : () => _loadDir(target),
                  style: TextButton.styleFrom(
                    padding: const EdgeInsets.symmetric(
                      horizontal: NasTokens.spaceXs,
                    ),
                    minimumSize: Size.zero,
                    tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                  ),
                  child: Text(
                    parts[i],
                    style: TextStyle(
                      fontSize: NasTokens.fontCaption,
                      color: context.nasTextSecondary,
                    ),
                  ),
                ),
        );
      }
    }

    return SingleChildScrollView(
      scrollDirection: Axis.horizontal,
      child: Row(children: nodes),
    );
  }

  /// 名字输入框（新建 / 重命名共用）
  Future<String?> _askName({
    required String title,
    required String confirmLabel,
    String initial = '',
  }) {
    final ctrl = TextEditingController(text: initial);
    String? invalid;
    return showDialog<String>(
      context: context,
      builder: (ctx) => StatefulBuilder(
        builder: (ctx, setLocal) => AlertDialog(
          title: Text(title),
          content: TextField(
            controller: ctrl,
            autofocus: true,
            decoration: InputDecoration(
              labelText: tr('sync.picker.nameLabel'),
              errorText: invalid,
            ),
            onSubmitted: (_) {
              final v = ctrl.text.trim();
              if (!isValidDirName(v)) {
                setLocal(() => invalid = tr('sync.picker.nameInvalid'));
                return;
              }
              Navigator.pop(ctx, v);
            },
          ),
          actions: [
            TextButton(
              onPressed: () => Navigator.pop(ctx),
              child: Text(tr('common.cancel')),
            ),
            FilledButton(
              onPressed: () {
                final v = ctrl.text.trim();
                if (!isValidDirName(v)) {
                  setLocal(() => invalid = tr('sync.picker.nameInvalid'));
                  return;
                }
                Navigator.pop(ctx, v);
              },
              child: Text(confirmLabel),
            ),
          ],
        ),
      ),
    );
  }

  Future<void> _newFolder() async {
    final parent = _path;
    if (parent == null) return;
    final name = await _askName(
      title: tr('sync.picker.newFolderTitle'),
      confirmLabel: tr('common.create'),
    );
    if (name == null || !mounted) return;
    try {
      final created = await _fs.createDir(parent, name);
      if (!mounted) return;
      // 建完直接进去：用户建目录通常就是为了选它
      await _loadDir(created);
    } catch (e) {
      if (!mounted) return;
      _toast(_describe(e));
    }
  }

  Future<void> _renameDir(SyncDirNode dir) async {
    final name = await _askName(
      title: tr('sync.picker.renameTitle'),
      confirmLabel: tr('common.save'),
      initial: dir.name,
    );
    if (name == null || !mounted || name.trim() == dir.name) return;
    try {
      await _fs.renameDir(joinAbs(_path!, dir.name), name);
      if (!mounted) return;
      await _loadDir(_path!);
    } catch (e) {
      if (!mounted) return;
      _toast(_describe(e));
    }
  }

  void _toast(String text) {
    final messenger = ScaffoldMessenger.maybeOf(context);
    messenger?.showSnackBar(SnackBar(content: Text(text)));
  }

  Widget _rootsView(BuildContext context) {
    if (_roots.isEmpty) {
      return Center(
        child: Text(
          tr('sync.picker.empty'),
          style: TextStyle(
            fontSize: NasTokens.fontCaption,
            color: context.nasTextSecondary,
          ),
        ),
      );
    }
    return ListView.builder(
      itemCount: _roots.length,
      itemBuilder: (ctx, i) {
        final r = _roots[i];
        return ListTile(
          dense: true,
          leading: Icon(_rootIcon(r), size: 20),
          title: Text(r.label),
          subtitle: r.kind == 'home'
              ? Text(
                  tr('sync.picker.root'),
                  style: TextStyle(
                    fontSize: NasTokens.fontMicro,
                    color: context.nasTextSecondary,
                  ),
                )
              : null,
          trailing: const Icon(Icons.chevron_right, size: 18),
          onTap: () => _loadDir(r.path.replaceAll(RegExp(r'/+$'), '')),
        );
      },
    );
  }

  Widget _dirsView(BuildContext context) {
    if (_dirs.isEmpty) {
      return Center(
        child: Text(
          tr('sync.picker.empty'),
          style: TextStyle(
            fontSize: NasTokens.fontCaption,
            color: context.nasTextSecondary,
          ),
        ),
      );
    }
    return ListView.builder(
      itemCount: _dirs.length,
      itemBuilder: (ctx, i) {
        final d = _dirs[i];
        return ListTile(
          dense: true,
          leading: const Icon(Icons.folder_outlined, size: 20),
          title: Text(d.name),
          trailing: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              const Icon(Icons.chevron_right, size: 18),
              PopupMenuButton<String>(
                tooltip: tr('sync.picker.more'),
                icon: const Icon(Icons.more_vert, size: 18),
                onSelected: (v) {
                  if (v == 'rename') unawaited(_renameDir(d));
                },
                itemBuilder: (_) => [
                  PopupMenuItem(
                    value: 'rename',
                    child: Text(tr('sync.picker.rename')),
                  ),
                ],
              ),
            ],
          ),
          onTap: () => _loadDir(joinAbs(_path!, d.name)),
        );
      },
    );
  }

  Widget _body(BuildContext context) {
    if (_loading) {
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
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(
                _error!,
                textAlign: TextAlign.center,
                style: TextStyle(
                  fontSize: NasTokens.fontCaption,
                  color: context.nasDanger,
                ),
              ),
              const SizedBox(height: NasTokens.spaceXs),
              TextButton.icon(
                onPressed: () => _atRoots ? _boot() : _loadDir(_path!),
                icon: const Icon(Icons.refresh, size: 16),
                label: Text(tr('common.refresh')),
              ),
            ],
          ),
        ),
      );
    }
    return _atRoots ? _rootsView(context) : _dirsView(context);
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return AlertDialog(
      title: Text(tr('sync.picker.localTitle')),
      content: SizedBox(
        width: 560,
        height: 420,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Row(
              children: [
                Expanded(child: _crumbs(context)),
                if (!_loading && _error == null)
                  IconButton(
                    tooltip: tr('common.refresh'),
                    onPressed: () => _atRoots ? _boot() : _loadDir(_path!),
                    icon: const Icon(Icons.refresh, size: 18),
                  ),
              ],
            ),
            Divider(height: 1, color: scheme.outlineVariant),
            const SizedBox(height: NasTokens.spaceXs),
            Expanded(child: _body(context)),
          ],
        ),
      ),
      actions: [
        TextButton.icon(
          // 根视图没有「当前目录」，没有地方可建
          onPressed: (_loading || _atRoots || !_fs.canSync) ? null : _newFolder,
          icon: const Icon(Icons.create_new_folder_outlined, size: 18),
          label: Text(tr('sync.picker.newFolder')),
        ),
        TextButton(          onPressed: () => Navigator.pop(context),
          child: Text(tr('common.cancel')),
        ),
        FilledButton(
          onPressed: (_loading || _atRoots) ? null : () => Navigator.pop(context, _path),
          child: Text(tr('sync.picker.choose')),
        ),
      ],
    );
  }
}
