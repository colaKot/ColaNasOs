import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:nas_ui/nas_ui.dart';

import 'package:colanas_os/features/settings/style_thumb.dart';

/// 设置页「风格画廊」的缩略图回归：
/// 遍历 [NasStyleRegistry.packs] 里的每一套 × 黑/白 渲染 [StyleThumb]，
/// 保证以后新增风格时缩略图也不会溢出或抛异常。
void main() {
  testWidgets('每套风格 × 黑/白：StyleThumb 都能渲染且不抛异常', (tester) async {
    for (final pack in NasStyleRegistry.packs) {
      for (final brightness in Brightness.values) {
        await tester.pumpWidget(
          MaterialApp(
            theme: NasTheme.styled(styleId: pack.id, brightness: brightness),
            home: Scaffold(
              body: Center(
                child: SizedBox(
                  width: 220,
                  height: 138,
                  child: StyleThumb(styleId: pack.id),
                ),
              ),
            ),
          ),
        );
        await tester.pump();
        expect(
          tester.takeException(),
          isNull,
          reason: '${pack.id} ${brightness.name} 的缩略图渲染异常',
        );
      }
    }
  });
}