import 'package:colanas_os/features/video/player_page.dart';
import 'package:flutter_test/flutter_test.dart';

/// 画面横向拖动手势的目标位置：起点 + 累计偏移，并夹在片源总长内。
/// 预览卡格子、进度条滑块与松手后的 seek 都共用这个值，必须同一口径。
void main() {
  test('起点 + 偏移，正常区间', () {
    expect(
      seekDragTargetMs(startMs: 30000, deltaMs: 15000, totalMs: 120000),
      45000,
    );
    expect(
      seekDragTargetMs(startMs: 30000, deltaMs: -10000, totalMs: 120000),
      20000,
    );
  });

  test('越界夹在 0..总长', () {
    expect(
      seekDragTargetMs(startMs: 30000, deltaMs: -90000, totalMs: 120000),
      0,
    );
    expect(
      seekDragTargetMs(startMs: 30000, deltaMs: 200000, totalMs: 120000),
      120000,
    );
    expect(seekDragTargetMs(startMs: 1000, deltaMs: 0, totalMs: 0), 0);
    expect(seekDragTargetMs(startMs: 1000, deltaMs: 0, totalMs: -1), 0);
  });
}
