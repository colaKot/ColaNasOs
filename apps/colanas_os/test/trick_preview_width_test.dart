import 'package:colanas_os/features/video/player_page.dart';
import 'package:flutter_test/flutter_test.dart';

/// 进度条缩略图预览卡尺寸：横屏照旧，竖屏减半（9:16 用 264 宽会长到 469 高，
/// 把播放器盖住）。这里是纯函数，直接按尺幅断言。
void main() {
  test('横屏片源：手机 264 / 桌面 168', () {
    expect(
      trickPreviewWidth(screenW: 400, cellW: 320, cellH: 180),
      264,
    );
    expect(
      trickPreviewWidth(screenW: 1440, cellW: 320, cellH: 180),
      168,
    );
  });

  test('竖屏片源：在横屏档位上再砍一半', () {
    // 9:16 手机：264 → 132，高度随之从 469 收到 234
    final w = trickPreviewWidth(screenW: 400, cellW: 180, cellH: 320);
    expect(w, 132);
    expect(320 * (w / 180), closeTo(234.7, 0.2));
    expect(
      trickPreviewWidth(screenW: 1440, cellW: 180, cellH: 320),
      84,
    );
  });

  test('窄屏兜底：卡片不会比屏幕宽', () {
    final w = trickPreviewWidth(screenW: 240, cellW: 320, cellH: 180);
    expect(w, 208);
  });
}
