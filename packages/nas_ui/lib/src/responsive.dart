import 'package:flutter/foundation.dart';

import 'tokens.dart';

/// 响应式布局判定：一套逻辑，两套布局。
///
/// 业务页面只依赖 [LayoutMode]，由布局层决定具体呈现（列表 / 双栏 / 侧边栏）；
/// 禁止为不同端各写一份页面。
enum LayoutMode {
  /// 手机竖屏、TV 之外的窄屏
  compact,

  /// 平板 / 窗口化桌面
  medium,

  /// 桌面大窗、TV
  expanded,
}

/// Material 3 断点（600 / 1024）。
LayoutMode layoutFor(double width) {
  if (width.isNaN || width <= 0) return LayoutMode.compact;
  if (width < NasTokens.breakpointTablet) return LayoutMode.compact;
  if (width < NasTokens.breakpointDesktop) return LayoutMode.medium;
  return LayoutMode.expanded;
}

/// 按整个视口判定档位：**短边**决定「是不是手机」。
///
/// 只按宽度判会把手机横屏（如 800×360）算成 `medium` 三栏：播放器一锁横屏，
/// 外壳就从紧凑切成三栏、整棵二级内容树重建 —— 选中库、下钻目录、三级详情
/// 全丢，返回时落回首页。平板 / 桌面窗口的短边都 ≥ 600，判定与 [layoutFor] 一致。
LayoutMode layoutForBox(double width, double height) {
  if (width.isNaN || width <= 0) return LayoutMode.compact;
  // 只在手机上按短边兜底：桌面把窗口拉成宽而矮（900×500）时仍是桌面，
  // 不该突然套一层手机底部导航。
  final phone = !kIsWeb &&
      (defaultTargetPlatform == TargetPlatform.android ||
          defaultTargetPlatform == TargetPlatform.iOS);
  if (phone &&
      height.isFinite &&
      height > 0 &&
      height < width &&
      height < NasTokens.breakpointTablet) {
    return LayoutMode.compact;
  }
  return layoutFor(width);
}

/// 双栏布局是否成立（列表 + 详情同屏）。
bool useTwoPane(double width) => layoutFor(width) != LayoutMode.compact;

/// 网格列数：给瀑布流 / 相册用，按宽度自适应。
int gridColumns(double width) {
  switch (layoutFor(width)) {
    case LayoutMode.compact:
      return 2;
    case LayoutMode.medium:
      return 4;
    case LayoutMode.expanded:
      return 6;
  }
}
