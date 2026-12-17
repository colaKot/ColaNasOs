import 'package:material_ui/material_ui.dart';
import 'package:nas_ui/nas_ui.dart';

/// 海报 / 网格大小滑块弹窗（影视列表、日本演员作品、剧集网格共用）。
///
/// 为什么不用 `AlertDialog`：M3 的 AlertDialog 自带三段 padding 与 IntrinsicWidth，
/// 窄屏上会被撑成整屏高度，里面只有一个滑块，看着像「空面板」（用户反馈
/// 「这个设置界面太大了」）。这里固定 360×150 自己排版：标题行（含百分比 / 重置）、
/// 滑块行、按钮行。
///
/// 返回值：用户点「确定」时返回新的倍率（0.7~2.0），取消返回 null。
/// 值本身由调用方按「每台机器一份」的 SettingsStore 键保存。
Future<double?> showPosterScaleDialog(
  BuildContext context, {
  required double value,
  double min = 0.7,
  double max = 2.0,
}) {
  var current = value.clamp(min, max);
  return showDialog<double>(
    context: context,
    builder: (ctx) => Dialog(
      child: SizedBox(
        width: 360,
        height: 150,
        child: StatefulBuilder(
          builder: (ctx, setLocal) {
            final pct = (current * 100).round();
            final steps = ((max - min) / 0.05).round().clamp(1, 60);
            return Padding(
              padding: const EdgeInsets.fromLTRB(18, 12, 12, 10),
              child: Column(
                children: [
                  Row(
                    children: [
                      const Icon(Icons.aspect_ratio, size: 18),
                      const SizedBox(width: 8),
                      Expanded(
                        child: Text(
                          tr('video.list.posterSize'),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: const TextStyle(
                            fontSize: 15,
                            fontWeight: FontWeight.w600,
                          ),
                        ),
                      ),
                      Text(
                        '$pct%',
                        style: TextStyle(
                          fontSize: 13,
                          fontWeight: FontWeight.w700,
                          color: Theme.of(ctx).colorScheme.primary,
                        ),
                      ),
                      const SizedBox(width: 4),
                      TextButton(
                        onPressed: () => setLocal(() => current = 1.0),
                        style: TextButton.styleFrom(
                          minimumSize: const Size(0, 28),
                          padding: const EdgeInsets.symmetric(horizontal: 8),
                          tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                        ),
                        child: Text(
                          tr('video.list.reset'),
                          style: const TextStyle(fontSize: 12),
                        ),
                      ),
                    ],
                  ),
                  Expanded(
                    child: Row(
                      children: [
                        Icon(
                          Icons.photo_size_select_small,
                          size: 18,
                          color: Theme.of(ctx).colorScheme.onSurfaceVariant,
                        ),
                        Expanded(
                          child: SliderTheme(
                            data: SliderTheme.of(ctx).copyWith(
                              trackHeight: 3,
                              overlayShape: const RoundSliderOverlayShape(
                                overlayRadius: 12,
                              ),
                            ),
                            child: Slider(
                              value: current,
                              min: min,
                              max: max,
                              divisions: steps,
                              label: '$pct%',
                              onChanged: (v) => setLocal(() => current = v),
                            ),
                          ),
                        ),
                        Icon(
                          Icons.photo_size_select_large,
                          size: 18,
                          color: Theme.of(ctx).colorScheme.onSurfaceVariant,
                        ),
                      ],
                    ),
                  ),
                  Row(
                    mainAxisAlignment: MainAxisAlignment.end,
                    children: [
                      TextButton(
                        onPressed: () => Navigator.pop(ctx),
                        child: Text(tr('common.cancel')),
                      ),
                      const SizedBox(width: 6),
                      FilledButton(
                        onPressed: () => Navigator.pop(ctx, current),
                        child: Text(tr('common.ok')),
                      ),
                    ],
                  ),
                ],
              ),
            );
          },
        ),
      ),
    ),
  );
}
