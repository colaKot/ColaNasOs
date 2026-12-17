import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/session.dart';

/// 在线搜字幕的结果。
class SubtitleFetchResult {
  const SubtitleFetchResult({required this.ok, this.name});

  /// true = 已下好一条外挂字幕（`name` 是落盘文件名）。
  final bool ok;

  /// 落盘的文件名（`MIDA-727-C.srt`）。只有成功时才有。
  final String? name;
}

/// 打开「在线搜索字幕」弹窗：搜索中 / 成功 / 失败（带原因与重试）。
///
/// 以前播放器只在 snackbar 里挂一句「正在搜索字幕…」，几十秒的长链路上
/// 用户看不到进度、也看不到失败原因；详情页更没有入口。现在两边共用这一个弹窗。
///
/// 关闭弹窗**不会**中断请求：服务端那趟抓取照常跑完，避免用户以为「关了就不找了」。
Future<SubtitleFetchResult?> showSubtitleFetchDialog(
  BuildContext context, {
  required String itemId,
  String? title,
  String? code,
}) {
  return showDialog<SubtitleFetchResult>(
    context: context,
    barrierDismissible: false,
    builder: (_) => _SubtitleFetchDialog(
      itemId: itemId,
      title: title,
      code: code,
    ),
  );
}

class _SubtitleFetchDialog extends StatefulWidget {
  const _SubtitleFetchDialog({required this.itemId, this.title, this.code});

  final String itemId;
  final String? title;
  final String? code;

  @override
  State<_SubtitleFetchDialog> createState() => _SubtitleFetchDialogState();
}

enum _Phase { searching, success, failed }

class _SubtitleFetchDialogState extends State<_SubtitleFetchDialog> {
  _Phase _phase = _Phase.searching;
  String? _name;
  String _reason = '';
  int _state = 0;
  int _elapsed = 0;
  Timer? _ticker;

  @override
  void initState() {
    super.initState();
    _run();
  }

  @override
  void dispose() {
    _ticker?.cancel();
    super.dispose();
  }

  Future<void> _run() async {
    _ticker?.cancel();
    setState(() {
      _phase = _Phase.searching;
      _elapsed = 0;
      _reason = '';
      _name = null;
    });
    _ticker = Timer.periodic(const Duration(seconds: 1), (_) {
      if (mounted) setState(() => _elapsed += 1);
    });
    try {
      final res = await ApiSession.instance.client.videoSubtitleFetch(
        body: <String, dynamic>{'id': widget.itemId},
      );
      if (!mounted) return;
      final state = (res['state'] as num?)?.toInt() ?? 5;
      final name = '${res['name'] ?? ''}';
      setState(() {
        _state = state;
        // SUB_STATE：1 成功 / 2 提不出片名 / 3 站内没找到 / 4 无中文 / 5 失败
        _phase = state == 1 ? _Phase.success : _Phase.failed;
        _name = name.isEmpty ? null : name;
        _reason = '${res['reason'] ?? ''}';
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _phase = _Phase.failed;
        _state = 5;
        _reason = '$e';
      });
    } finally {
      _ticker?.cancel();
    }
  }

  /// 失败原因 → 一句人话 + 是否值得再点一次。
  ({String text, bool retry}) _explain() {
    final reason = _reason.toLowerCase();
    if (_state == 4 || reason.contains('no_chinese_sub')) {
      return (text: tr('video.subtitle.err.noChinese'), retry: true);
    }
    if (_state == 3 || reason.contains('movie_not_found')) {
      return (text: tr('video.subtitle.err.notFound'), retry: true);
    }
    if (_state == 2 || reason.contains('no_code') || reason.contains('no_title')) {
      return (text: tr('video.subtitle.err.noCode'), retry: false);
    }
    if (reason.contains('daily_limit')) {
      return (text: tr('video.subtitle.err.dailyLimit'), retry: false);
    }
    if (reason.contains('no_source_configured')) {
      return (text: tr('video.subtitle.err.noSource'), retry: false);
    }
    if (reason.contains('write_failed')) {
      return (text: tr('video.subtitle.err.writeFailed'), retry: true);
    }
    if (reason.contains('network')) {
      return (text: tr('video.subtitle.err.network'), retry: true);
    }
    return (
      text: tr('video.subtitle.err.unknown', {'reason': _reason}),
      retry: true,
    );
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final explain = _phase == _Phase.failed ? _explain() : null;
    return AlertDialog(
      title: Row(
        children: [
          Icon(
            _phase == _Phase.searching
                ? Icons.travel_explore
                : _phase == _Phase.success
                ? Icons.subtitles
                : Icons.error_outline,
            size: 20,
            color: _phase == _Phase.success
                ? scheme.primary
                : _phase == _Phase.failed
                ? scheme.error
                : scheme.onSurfaceVariant,
          ),
          const SizedBox(width: 8),
          Expanded(child: Text(tr('video.subtitle.title'))),
        ],
      ),
      content: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          if ((widget.title ?? '').trim().isNotEmpty)
            Text(
              widget.title!,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(fontSize: 13, color: scheme.onSurfaceVariant),
            ),
          if ((widget.code ?? '').trim().isNotEmpty)
            Padding(
              padding: const EdgeInsets.only(top: 2),
              child: Text(
                widget.code!,
                style: TextStyle(fontSize: 12, color: scheme.onSurfaceVariant),
              ),
            ),
          const SizedBox(height: 12),
          if (_phase == _Phase.searching) ...[
            LinearProgressIndicator(minHeight: 3),
            const SizedBox(height: 12),
            Text(
              tr('video.subtitle.searching'),
              style: TextStyle(fontSize: 13, color: scheme.onSurface),
            ),
            const SizedBox(height: 4),
            Text(
              tr('video.subtitle.hint', {'sec': '$_elapsed'}),
              style: TextStyle(fontSize: 12, color: scheme.onSurfaceVariant),
            ),
          ] else if (_phase == _Phase.success) ...[
            Text(
              tr('video.subtitle.success'),
              style: TextStyle(fontSize: 13, color: scheme.onSurface),
            ),
            if (_name != null) ...[
              const SizedBox(height: 6),
              SelectableText(
                _name!,
                style: TextStyle(fontSize: 12, color: scheme.onSurfaceVariant),
              ),
            ],
            const SizedBox(height: 6),
            Text(
              tr('video.subtitle.savedTo'),
              style: TextStyle(fontSize: 12, color: scheme.onSurfaceVariant),
            ),
          ] else ...[
            Text(
              explain!.text,
              style: TextStyle(fontSize: 13, color: scheme.onSurface),
            ),
          ],
          const SizedBox(height: 12),
          Text(
            tr('video.subtitle.sourceLine'),
            style: TextStyle(fontSize: 11, color: scheme.onSurfaceVariant),
          ),
        ],
      ),
      actions: [
        if (_phase == _Phase.searching)
          TextButton(
            onPressed: () => Navigator.of(context).pop(
              const SubtitleFetchResult(ok: false),
            ),
            child: Text(tr('common.cancel')),
          )
        else ...[
          if (_phase == _Phase.failed && explain!.retry)
            TextButton(
              onPressed: _run,
              child: Text(tr('video.subtitle.retry')),
            ),
          FilledButton(
            onPressed: () => Navigator.of(context).pop(
              SubtitleFetchResult(ok: _phase == _Phase.success, name: _name),
            ),
            child: Text(tr('common.close')),
          ),
        ],
      ],
    );
  }
}
