import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:nas_ui/nas_ui.dart';

/// 风格库（NasStyleRegistry）的契约测试：
/// 以后每加一套风格，这里的遍历会自动把它 × 黑/白 都过一遍，
/// 缺调色板、底图基色对不上、主题没跟随都会在这里被拦住。
void main() {
  test('布局注册表：5 种布局，未知 id 回退默认 sideDouble', () {
    expect(NasLayoutRegistry.defaultId, 'sideDouble');
    expect(
      NasLayoutRegistry.options.map((o) => o.id).toList(),
      ['sideDouble', 'topBar', 'sideFlyout', 'singleSidebar', 'dock'],
    );
    expect(NasLayoutRegistry.kindOf('dock'), NasLayoutKind.dock);
    expect(NasLayoutRegistry.find('not-a-layout').kind, NasLayoutKind.sideDouble);
    expect(NasLayoutRegistry.contains('topBar'), isTrue);
    expect(NasLayoutRegistry.contains('not-a-layout'), isFalse);
  });

  test('注册表：三套新风格在前（含书卷），经典三套在后，id 唯一，未知 id 回退默认', () {
    expect(NasStyleRegistry.defaultId, 'soda');
    expect(
      NasStyleRegistry.primaryPacks.map((p) => p.id).toList(),
      ['soda', 'mono', 'night', 'folio'],
    );
    expect(
      NasStyleRegistry.legacyPacks.map((p) => p.id).toList(),
      ['aurora', 'card', 'fluent'],
    );
    final ids = NasStyleRegistry.packs.map((p) => p.id).toSet();
    expect(ids.length, NasStyleRegistry.packs.length, reason: '风格 id 不能重复');
    expect(NasStyleRegistry.find('not-a-style').id, NasStyleRegistry.defaultId);
    expect(NasStyleRegistry.contains('soda'), isTrue);
    expect(NasStyleRegistry.contains('not-a-style'), isFalse);
  });

  test('每套风格 × 黑/白：调色板基色与规格基色一致、背景基色不透明', () {
    for (final pack in NasStyleRegistry.packs) {
      for (final brightness in Brightness.values) {
        final base = brightness == Brightness.dark
            ? NasTheme.dark()
            : NasTheme.light();
        final spec = pack.resolve(brightness, base.colorScheme);
        final pal = pack.palette(brightness);
        expect(
          pal.base,
          spec.baseColor,
          reason: '${pack.id} ${brightness.name} 调色板基色与底图基色应一致',
        );
        expect(
          spec.baseColor.a,
          greaterThan(0.99),
          reason: '${pack.id} 底图基色必须不透明（弹窗合成依赖它）',
        );
        expect(spec.background, isNotNull);
      }
    }
  });

  test('每套风格 × 黑/白：NasTheme.styled 的 surface 跟随风格包', () {
    for (final pack in NasStyleRegistry.packs) {
      for (final brightness in Brightness.values) {
        final theme = NasTheme.styled(styleId: pack.id, brightness: brightness);
        expect(theme.brightness, brightness);
        expect(
          theme.colorScheme.surface,
          pack.palette(brightness).base,
          reason: '${pack.id} ${brightness.name} 的 surface 没跟随风格包',
        );
        expect(theme.colorScheme.onSurface, pack.palette(brightness).ink);
        expect(theme.scaffoldBackgroundColor, Colors.transparent);
      }
    }
  });
}