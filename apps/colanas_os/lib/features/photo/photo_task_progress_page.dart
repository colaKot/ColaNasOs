import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/session.dart';
import '../../shell/app_widgets.dart';

/// AI 任务进度（相册 · AI 分组的二级菜单）。
///
/// 从「AI 设置 → 任务进度」整块搬出来：AI 设置是超管专属（模型 / 参数 / MCP），
/// 但「我的照片识别到哪一步了」是每个账号自己关心的事。所以这页只用 `photo:read`
/// 权限，任何账号都能进；进度数字由服务端按**当前账号可见的相册来源**统计，
/// 不会把别人的照片算进来。
class PhotoTaskProgressPage extends StatefulWidget {
  const PhotoTaskProgressPage({super.key});

  @override
  State<PhotoTaskProgressPage> createState() => _PhotoTaskProgressPageState();
}

class _PhotoTaskProgressPageState extends State<PhotoTaskProgressPage> {
  bool _loading = true;
  String? _error;
  PhotoAiSettings? _settings;
  bool _busy = false;
  Timer? _timer;

  ApiClient get _client => ApiSession.instance.client;

  @override
  void initState() {
    super.initState();
    _load();
    // 队列是后台连续跑的：页面开着时每 5 秒拉一次，进度条才会动。
    _timer = Timer.periodic(const Duration(seconds: 5), (_) => _refresh());
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  Future<void> _load() async {
    if (mounted) setState(() => _error = null);
    try {
      final settings = await _client.photoAiConfig();
      if (!mounted) return;
      setState(() {
        _settings = settings;
        _loading = false;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _error = '$e';
        _loading = false;
      });
    }
  }

  Future<void> _refresh() async {
    if (_busy || _loading) return;
    try {
      final settings = await _client.photoAiConfig();
      if (!mounted) return;
      setState(() => _settings = settings);
    } catch (_) {
      // 轮询失败保持上一屏，不弹错误
    }
  }

  /// 暂停 / 继续是整个识别队列的动作（会同时影响所有账号的待处理照片），
  /// 所以只给超级管理员。普通账号只看进度。
  Future<void> _togglePause(bool paused) async {
    if (_busy) return;
    setState(() => _busy = true);
    try {
      await _client.photoAiQueuePause(
        body: PhotoAiQueuePauseBody(paused: paused),
      );
      await _refresh();
    } catch (e) {
      if (mounted) NasSnack.show(context, '$e', error: true);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    if (_loading) return const NasLoading();
    if (_error != null) return NasErrorState(message: _error!, onRetry: _load);
    final s = _settings!;
    final style = context.nasStyle;
    return RefreshIndicator(
      onRefresh: _refresh,
      child: ListView(
        padding: const EdgeInsets.fromLTRB(16, 12, 16, 28),
        children: [
          Text(
            tr('photo.ai.progressHint'),
            style: TextStyle(
              fontSize: NasTokens.fontCaption,
              color: context.nasTextSecondary,
            ),
          ),
          const SizedBox(height: 14),
          Container(
            padding: const EdgeInsets.all(16),
            decoration: BoxDecoration(
              color: style.panelColor,
              borderRadius: BorderRadius.circular(14),
              border: Border.all(color: style.panelBorderColor),
            ),
            child: _queueCard(s),
          ),
        ],
      ),
    );
  }

  Widget _queueCard(PhotoAiSettings s) {
    final queue = s.queue;
    final scheme = Theme.of(context).colorScheme;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          children: [
            const Icon(Icons.donut_large_outlined, size: 18),
            const SizedBox(width: 8),
            Text(
              tr('photo.ai.taskProgress'),
              style: const TextStyle(fontWeight: FontWeight.w600),
            ),
            const Spacer(),
            if (queue.jobs.every((j) => j.pending == 0))
              Text(
                tr('photo.ai.allDone'),
                style: TextStyle(fontSize: 12, color: context.nasTextSecondary),
              ),
            if (ApiSession.instance.isAdmin)
              TextButton(
                onPressed: _busy ? null : () => _togglePause(!queue.paused),
                child: Text(queue.paused ? tr('photo.ai.resume') : tr('photo.ai.pause')),
              ),
            NasRefreshButton(onPressed: _refresh),
          ],
        ),
        if (queue.paused)
          Padding(
            padding: const EdgeInsets.only(bottom: 8),
            child: Text(
              tr('photo.ai.paused'),
              style: TextStyle(color: scheme.error, fontSize: 12),
            ),
          ),
        // 「已分析张数一模一样」是正常的（一次分析同时产出人脸 / 场景 / 向量），
        // 这里先说清楚，免得用户当成前端没联动。
        Padding(
          padding: const EdgeInsets.only(top: 2, bottom: 2),
          child: Text(
            tr('photo.ai.queueHint'),
            style: TextStyle(fontSize: 11, height: 1.35, color: context.nasTextSecondary),
          ),
        ),
        for (final job in queue.jobs) _queueRow(job),
      ],
    );
  }

  Widget _queueRow(PhotoAiQueueJob job) {
    final running = job.status == 'running';
    final disabled = job.status == 'disabled';
    final percent = disabled ? 0 : job.percent;
    final status = disabled
        ? tr('photo.ai.status.disabled')
        : running
            ? tr('photo.ai.status.running')
            : tr('photo.ai.status.idle');
    final scheme = Theme.of(context).colorScheme;
    return Padding(
      padding: const EdgeInsets.only(top: 10),
      child: Column(
        children: [
          Row(
            children: [
              Container(
                width: 6,
                height: 6,
                decoration: BoxDecoration(
                  shape: BoxShape.circle,
                  color: disabled
                      ? scheme.outline
                      : running
                          ? scheme.primary
                          : scheme.tertiary,
                ),
              ),
              const SizedBox(width: 6),
              Text(job.label, style: const TextStyle(fontSize: 13)),
              const SizedBox(width: 8),
              Text(
                status,
                style: TextStyle(fontSize: 11, color: context.nasTextSecondary),
              ),
              const Spacer(),
              Text(
                // 显示条数而不是百分比：1.9 万张里跑 100 多张，百分比四舍五入永远 0%，
                // 用户就以为「完全没动」。有总数时给 done/total。
                job.total > 0 ? '${job.done} / ${job.total}' : '$percent%',
                style: TextStyle(fontSize: 12, color: context.nasTextSecondary),
              ),
            ],
          ),
          if (job.detail.isNotEmpty) ...[
            const SizedBox(height: 2),
            // 人脸 / 场景 / 向量由同一次分析产出，左侧「已分析张数」必然相同；
            // 这一行给的是**各模块自己的产出数**，用来证明不是同一个数字复制三遍。
            Padding(
              padding: const EdgeInsets.only(left: 12),
              child: Text(
                job.detail,
                style: TextStyle(fontSize: 11, color: context.nasTextSecondary),
              ),
            ),
          ],
          const SizedBox(height: 5),
          ClipRRect(
            borderRadius: BorderRadius.circular(3),
            child: LinearProgressIndicator(
              value: job.total > 0
                  ? (job.done / job.total).clamp(0.0, 1.0)
                  : percent / 100,
              minHeight: 4,
              backgroundColor: scheme.surfaceContainerHighest,
            ),
          ),
        ],
      ),
    );
  }
}
