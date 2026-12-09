import 'package:flutter/material.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/app_visibility.dart';
import '../../core/launch_mode.dart';
import '../../core/session.dart';
import '../../shell/app_nav_shell.dart';
import 'backup/photo_backup_banner.dart';
import 'backup_page.dart';
import 'cleanup_page.dart';
import 'footprint_map_page.dart';
import 'memory_page.dart';
import 'photo_page.dart';
import 'photo_on_this_day_page.dart';
import 'photo_ai_settings_page.dart';
import 'photo_ai_center_page.dart';
import 'photo_assistant_page.dart';
import 'photo_journey_page.dart';
import 'photo_locate.dart';
import 'photo_time_contrast_page.dart';
import 'photo_folders_page.dart';
import 'photo_home_page.dart';
import 'photo_face_relations_page.dart';
import 'photo_models_page.dart';
import 'photo_geo_page.dart';
import 'photo_growth_page.dart';
import 'photo_task_progress_page.dart';

import 'photo_about_page.dart';
import 'photo_source_page.dart';
import 'photo_timeline_tab.dart';
import 'photo_trash_page.dart';
import 'smart_page.dart';

/// 相册主页：左侧二级导航 + 右侧内容区。
///
/// 分组顺序：照片 / 回忆 / 相册 / AI / 设置。
/// 导航本身由 [AppNavShell] 统一实现，菜单内容来自 `contracts/apps.json#nav`；
/// 这里只剩「菜单项 id → 页面」。
class PhotoShellPage extends StatefulWidget {
  const PhotoShellPage({super.key});

  @override
  State<PhotoShellPage> createState() => _PhotoShellPageState();
}

class _PhotoShellPageState extends State<PhotoShellPage> {
  /// 相册首页的卡片要能跳到别的菜单项（如「回忆」「人物」），走外部选中项
  final NavSelection _selection = NavSelection(
    currentLaunchMode == AppLaunchMode.photo ? 'timeline' : 'home',
  );

  @override
  void initState() {
    super.initState();
    PhotoLocator.target.addListener(_onLocateRequest);
  }

  @override
  void dispose() {
    PhotoLocator.target.removeListener(_onLocateRequest);
    super.dispose();
  }

  /// 别处点了「定位图片」：先把相册切到时间轴，位置由 PhotoPage 自己锚定。
  void _onLocateRequest() {
    if (!mounted) return;
    _selection.select('timeline');
  }

  Widget _content(String key) {
    // 契约里没有、但页面已实现的入口：
    //   · onThisDay —— 往年今日，是否恢复成菜单项待定；
    //   · smartRules —— 「自定义规则」栏目已按需求下线，规则能力与页面保留，
    //     只是不再提供入口（以后要恢复只需在 apps.json 里加回菜单项）；
    //   · duplicateInsight —— 「重复洞察」已并入「相似清理」，旧标识保留为兼容别名，
    //     指向同一个合并页，避免历史入口 / 脚本 / 收藏落到空白页；
    //   · models —— 「模型目录」对所有角色隐藏入口，页面与能力保留
    //     （直接访问时仍能打开，只是界面上不再提供入口）。
    //   · preview —— 「预览设置」已并入「相册来源」，旧标识保留为跳转别名，
    //     避免历史入口 / 收藏的菜单项落到空白页。
    //   · relations —— 「人物关系」已并入「人物」页（人脸墙正下方），
    //     独立页只留作直达 / 旧入口兜底，菜单里不再出现。
    // 用 nav-orphan 登记，避免被当成死代码删掉（`app-nav.check` 的白名单）。
    // nav-orphan: onThisDay, smartRules, duplicateInsight, models, preview, relations
    switch (key) {
      case 'home':
        return PhotoHomePage(embedded: true, onNavigate: _selection.select);
      case 'timeline':
        // 手机端这一个 tab 里还有「全部 / 年份 / 今天 / 收藏」四种看法（浮动胶囊），
        // 桌面端 PhotoTimelineTab 会直接退回 PhotoPage，形态不变。
        return const PhotoTimelineTab();
      case 'onThisDay':
        return const PhotoOnThisDayPage(embedded: true);
      case 'photoAiCenter':
        return PhotoAiCenterPage(onNavigate: _selection.select);
      case 'taskProgress':
        // 任务进度对所有账号开放：进度数字由服务端按当前账号的相册来源统计
        return const PhotoTaskProgressPage();
      case 'assistant':
        return const PhotoAssistantPage();
      case 'favorites':
        return const PhotoPage(favoriteOnly: true);
      case 'album':
        return const PhotoPage(view: PhotoPageView.album);
      case 'footprint':
        return const FootprintMapPage(embedded: true);
      case 'memory':
        return const PhotoMemoryPage(embedded: true);
      case 'dayFrame':
        return const PhotoDayFramePage(embedded: true);
      case 'tickets':
        return const PhotoTicketsPage(embedded: true);
      case 'year':
        return const PhotoAnnualPage(embedded: true);
      case 'timeContrast':
        return const PhotoTimeContrastPage();
      case 'journey':
        return const PhotoJourneyPage();
      case 'growth':
        return const PhotoGrowthTrackPage();
      case 'duplicateInsight':
        // 合并后的兼容别名：统一走「相似清理」页
        return const PhotoCleanupPage(embedded: true);
      case 'smartRules':
        return const PhotoSmartPage(embedded: true, section: 'rules');
      case 'activities':
        return const PhotoSmartPage(embedded: true, section: 'activities');
      case 'search':
        return const PhotoSmartPage(embedded: true, section: 'search');
      case 'faces':
        return const PhotoSmartPage(embedded: true, section: 'faces');
      case 'relations':
        return const PhotoFaceRelationsPage(embedded: true);
      case 'scenes':
        return const PhotoSmartPage(embedded: true, section: 'scenes');
      case 'cleanup':
        return const PhotoCleanupPage(embedded: true);
      case 'backup':
        return const PhotoBackupPage(embedded: true);
      case 'about':
        // 「关于」只在相册独立端出现（契约里 `when: standalone`）：
        // 主客户端的版本信息在「设置 → 关于」，这里再放一份会把用户绕晕。
        return const PhotoAboutPage();
      case 'trash':
        return const PhotoTrashPage();
      case 'source':
        return const PhotoSourcePage();
      case 'gps':
        return const PhotoGeoPage();
      case 'folders':
        return const PhotoFoldersPage();
      case 'preview':
        // 旧菜单项别名：「预览设置」模块已经放在「相册来源」页底部，
        // 这里直接落到来源页，不再单独渲染一个半屏的设置列表。
        return const PhotoSourcePage();
      case 'aiSettings':
        // 菜单侧已按 superAdmin 过滤；这里再挡一层，防止程序化跳转 /
        // 旧收藏的标识绕过菜单直接把设置页渲染出来。
        if (!ApiSession.instance.isAdmin) return const _NoAccessPane();
        return const PhotoAiSettingsPage();
      case 'models':
        return const PhotoModelsPage();
      default:
        return const _PendingPane();
    }
  }

  @override
  Widget build(BuildContext context) {
    // 相册独立端：没有工作台，不显示「回工作台」的房子；登录后直接落在照片时间轴。
    final standalone = currentLaunchMode == AppLaunchMode.photo;
    return AppNavShell(
      appId: 'photo',
      defaultKey: standalone ? 'timeline' : 'home',
      selection: _selection,
      showHome: !standalone,
      // 「更多」页顶部放手机备份大横条（与工作台同一个入口，点进去就是备份页）
      moreHeader: standalone && isMobileApp()
          ? const PhotoBackupBanner()
          : null,
      // 「相册备份」只在手机 App 出现（契约里该项 `when: mobileApp`）：
      // 它要读本机相册权限，web / 桌面没有这个东西
      conditions: {
        if (isMobileApp()) 'mobileApp',
        // 相册独立端专有条目（「关于」）：主客户端有自己的「设置 → 关于」
        if (standalone) 'standalone',
        // AI 设置（模型 / 识别参数）涉及整库配置，只给超级管理员看
        if (ApiSession.instance.isAdmin) 'superAdmin',
      },
      content: _content,
    );
  }
}

/// 非超级管理员直接落到仅管理员页面时的兜底：不渲染功能，只给一句说明。
class _NoAccessPane extends StatelessWidget {
  const _NoAccessPane();

  @override
  Widget build(BuildContext context) {
    return Center(
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          Icon(
            Icons.lock_outline,
            size: 40,
            color: context.nasTextSecondary,
          ),
          const SizedBox(height: NasTokens.spaceSm),
          Text(
            tr('common.noPermission'),
            style: const TextStyle(fontSize: NasTokens.fontSubtitle),
          ),
          const SizedBox(height: NasTokens.spaceXs),
          Text(
            tr('common.noPermissionHint'),
            style: TextStyle(
              fontSize: NasTokens.fontCaption,
              color: context.nasTextSecondary,
            ),
          ),
        ],
      ),
    );
  }
}

class _PendingPane extends StatelessWidget {
  const _PendingPane();

  @override
  Widget build(BuildContext context) {
    return Center(
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          Icon(
            Icons.construction_outlined,
            size: 40,
            color: context.nasTextSecondary,
          ),
          const SizedBox(height: NasTokens.spaceSm),
          Text(
            tr('common.pending'),
            style: TextStyle(
              fontSize: NasTokens.fontSubtitle,
              color: context.nasTextSecondary,
            ),
          ),
          const SizedBox(height: NasTokens.spaceXs),
          Text(
            tr('common.pendingHint'),
            style: TextStyle(
              fontSize: NasTokens.fontCaption,
              color: context.nasTextSecondary,
            ),
          ),
        ],
      ),
    );
  }
}
