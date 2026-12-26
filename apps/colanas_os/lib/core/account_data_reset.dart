import 'dart:async';

import 'package:flutter/widgets.dart' show PaintingBinding;

import '../features/blog/blog_player.dart';
import '../features/discover/shell/discover_shell_view.dart';
import '../features/files/files_page.dart';
import '../features/music/music_cache.dart';
import '../features/music/music_playback.dart';
import '../features/music/shell/compat/getx.dart';
import '../features/music/shell/compat/host.dart' show CacheKeys, CacheManager;
import '../features/music/shell/detail/controller/music_detail_controllers.dart';
import '../features/music/shell/list/service/music_list_cache.dart';
import '../features/music/shell/list/service/music_playlist_prefetch.dart';
import '../features/music/shell/playlist/controller/cola_playlist_controller.dart';
import '../features/music/shell/play_service/controller/cola_player_controller.dart';
import '../features/music/shell/sub_list/controller/cola_sub_list_controller.dart';
import '../features/photo/backup/cola_photo_backup_controller.dart';
import '../features/photo/photo_locate.dart';
import '../features/sync/sync_scheduler.dart';
import '../features/transfer/transfer_manager.dart';
import '../features/update/update_service.dart';
import '../features/video/detail/video_detail_router.dart';
import '../features/video/library_types.dart';
import '../features/video/series_display.dart';
import '../features/video/video_image_library_page.dart';
import '../features/video/video_shell.dart';
import '../shell/app_nav_shell.dart';
import '../shell/shell_back.dart';
import 'lan_detect.dart';

/// 切换账号 / 服务器（以及退出、会话失效）时，清掉所有跨账号共享的进程内状态。
///
/// 只重建 [AppShell] 不够：这些单例 / 静态缓存不挂在 widget 树下面，
/// 不主动清就会把上一个账号的图片库翻页、音乐队列、传输记录、导航分组等
/// 带到下一个账号。页面自身的请求数据由带 Key 的整棵外壳树重建来重新拉取。
abstract final class AccountDataReset {
  static void resetForAccountSwitch() {
    // 全局图片缓存：封面 / 缩略图 / 头像都可能属于上一个服务器。
    PaintingBinding.instance.imageCache
      ..clear()
      ..clearLiveImages();

    // 外壳之间的桥：二级菜单选中项、动态媒体库分组、返回栈。
    AppNavBridge.resetAll();
    ShellBack.clearAll();

    // 影视：图片库翻页快照、剧展示名映射、库类型映射、外壳选中库与详情栈。
    VideoImageLibraryPage.clearCache();
    SeriesDisplayStore.reset();
    VideoLibraryTypes.clear();
    VideoShellPage.resetForAccountSwitch();
    VideoDetailRouter.instance.resetForAccountSwitch();
    LanDetect.reset();

    // 音乐：列表缓存（内存 + 磁盘）、预取、详情缓存、播放队列与音频缓存。
    unawaited(MusicListCache.instance.clearAll().catchError((_) {}));
    MusicPlaylistPrefetch.reset();
    // 音乐「按文件夹筛选」记住的源路径属于上一个账号，不能发给新账号过滤。
    CacheManager().remove(CacheKeys.musicListSelectedPaths);
    AlbumDetailController.clearCache();
    ArtistDetailController.clearCache();
    // 音乐模块里这两个浮层状态是全局注册的，不随页面销毁；切号时连同
    // 它们记住的专辑/歌手/歌单 payload 一起丢掉。
    if (Get.isRegistered<MusicSubListOverlayController>()) {
      Get.delete<MusicSubListOverlayController>(force: true);
    }
    if (Get.isRegistered<PlayListOverlayController>()) {
      Get.delete<PlayListOverlayController>(force: true);
    }
    if (Get.isRegistered<MusicPlayServiceController>()) {
      unawaited(
        Get.find<MusicPlayServiceController>()
            .resetForAccountSwitch()
            .catchError((_) {}),
      );
    }
    // 没有队列 / 没在播时不调 clearQueue：它会触发播放器懒创建，
    // 测试环境和没进过音乐模块的会话都不该因此初始化 media_kit。
    final legacyMusic = MusicPlaybackService.instance;
    if (legacyMusic.queue.isNotEmpty ||
        legacyMusic.index >= 0 ||
        legacyMusic.playing) {
      legacyMusic.clearQueue();
    }
    unawaited(MusicCache.instance.clear().catchError((_) {}));

    // 博客 / 播客播放、文件 / 相册的跨页请求、传输、更新提示、发现页控制器。
    unawaited(BlogPlayer.instance.clearQueue().catchError((_) {}));
    FilesPage.resetForAccountSwitch();
    PhotoLocator.reset();
    PhotoBackupController.instance.onAccountSwitched();
    TransferManager.instance.resetForAccountSwitch();
    UpdateService.instance.resetForAccountSwitch();
    DiscoverShellView.resetState();
    SyncScheduler.instance.onAccountSwitched();
  }

  /// 新账号的 token / baseUrl / scopes 都已就绪后，再启动依赖当前会话的加载。
  /// 必须和 [resetForAccountSwitch] 分开：切换开始时就重拉会打到旧服务器。
  static void resumeAfterAccountSwitch() {
    unawaited(
      PhotoBackupController.instance.loadLibraries().catchError((_) {}),
    );
    SyncScheduler.instance.resumeAfterAccountSwitch();
  }
}