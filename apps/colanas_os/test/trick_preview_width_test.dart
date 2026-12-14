import 'package:colanas_os/features/video/player_page.dart';
import 'package:flutter_test/flutter_test.dart';

/// 进度条缩略图预览卡尺寸：按屏宽按比例给（4K 下不再被 168 卡死），
/// 竖屏减半（9:16 用大宽度会长得把播放器盖住），窄屏兜底不超屏宽。
/// 这里是纯函数，直接按尺幅断言。
void main() {
  test('横屏片源：手机 62% / 桌面 16%，各自夹在区间内', () {
    // 手机 400 → 248
    expect(trickPreviewWidth(screenW: 400, cellW: 320, cellH: 180), 248);
    // 1440 → 230.4
    expect(
      trickPreviewWidth(screenW: 1440, cellW: 320, cellH: 180),
      closeTo(230.4, 0.01),
    );
    // 2560（4K@150%）→ 409.6，明显比旧值 168 大一倍多
    expect(
      trickPreviewWidth(screenW: 2560, cellW: 320, cellH: 180),
      closeTo(409.6, 0.01),
    );
    // 3840（4K@100%）→ 614.4 被 420 封顶
    expect(trickPreviewWidth(screenW: 3840, cellW: 320, cellH: 180), 420);
    // 1920 → 307.2
    expect(
      trickPreviewWidth(screenW: 1920, cellW: 320, cellH: 180),
      closeTo(307.2, 0.01),
    );
  });

  test('竖屏片源：在横屏档位上再砍一半', () {
    // 手机 400 → 248 的一半 124，高度从 441 收到 220
    final w = trickPreviewWidth(screenW: 400, cellW: 180, cellH: 320);
    expect(w, 124);
    expect(320 * (w / 180), closeTo(220.4, 0.2));
    // 2560 → 204.8
    expect(
      trickPreviewWidth(screenW: 2560, cellW: 180, cellH: 320),
      closeTo(204.8, 0.01),
    );
  });

  test('窄屏兜底：卡片不会比屏幕宽', () {
    // 240 * 0.62 = 148.8 → 夹到 200，再被 240-32=208 兜底，仍取 200
    expect(trickPreviewWidth(screenW: 240, cellW: 320, cellH: 180), 200);
    // 200 宽屏：夹到 200，再被 168 兜底
    expect(trickPreviewWidth(screenW: 200, cellW: 320, cellH: 180), 168);
  });
}
