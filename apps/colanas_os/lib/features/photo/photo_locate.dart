import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

/// 「定位图片」：从任何一处照片右键 / 长按，跳到**时间轴**里这张照片的位置。
///
/// 为什么走一个全局 notifier 而不是 Navigator 传参：
///   · 时间轴不是一个独立路由，而是相册外壳里的一个 tab（`PhotoShellPage` 的
///     `NavSelection`），从别的 tab / 大图 / 对话框里没法「push」过去；
///   · 跳到时间轴要同时做两件事 —— 外壳切 tab、时间轴页锚定到这张照片并高亮，
///     这两件事发生在两个 widget 里，中间只有这个 notifier 是公共的。
///
/// 语义是「最新一次请求」：seq 自增，时间轴页只处理比自己上次处理过的更大的 seq，
/// 所以重复点同一张也只会定位一次。
class PhotoLocateTarget {
  const PhotoLocateTarget({
    required this.id,
    required this.takenAt,
    required this.seq,
  });

  final String id;
  final int takenAt;
  final int seq;
}

class PhotoLocator {
  PhotoLocator._();

  static final ValueNotifier<PhotoLocateTarget?> target =
      ValueNotifier<PhotoLocateTarget?>(null);

  /// 已被时间轴处理到的序号（**全局**，不挂在某个页面实例上）。
  ///
  /// 否则收藏 / 今天 / 重进相册都会新建一个 PhotoPage，各自从 0 开始判断，
  /// 会把这个早就不新鲜的「定位」又执行一遍。
  static int handledSeq = 0;

  static int _seq = 0;

  /// 切换账号 / 服务器：清掉待处理的定位请求与全局序号。
  static void reset() {
    target.value = null;
    handledSeq = 0;
    _seq = 0;
  }

  /// 请求「去时间轴找这张照片」
  static void request({required String id, required int takenAt}) {
    _seq += 1;
    target.value = PhotoLocateTarget(id: id, takenAt: takenAt, seq: _seq);
  }

  /// 有没有还没被处理的定位请求
  static bool get pending {
    final t = target.value;
    return t != null && t.seq > handledSeq;
  }
}

/// 右键 / 长按菜单里的一项：「定位到时间轴」
///
/// 只有 id + 拍摄时间也能用（人脸墙、同框照片这些地方拿到的是 `PhotoFaceItem`，
/// 不是 `PhotoItem`），所以对外两个入口共用一个实现。
NasMenuEntry photoLocateMenuEntryFor(
  BuildContext context, {
  required String id,
  required int takenAt,
}) {
  return NasMenuEntry(
    label: tr('photo.locate.action'),
    icon: Icons.my_location,
    onSelected: () => locatePhotoInTimeline(context, id: id, takenAt: takenAt),
  );
}

NasMenuEntry photoLocateMenuEntry(BuildContext context, PhotoItem item) =>
    photoLocateMenuEntryFor(context, id: item.id, takenAt: item.takenAt);

/// 触发定位：先登记请求，再把当前叠着的路由（大图 / 对话框）收掉，
/// 让用户真正看到时间轴。外壳不在路由栈里时 `popUntil` 是空操作。
Future<void> locatePhotoInTimeline(
  BuildContext context, {
  required String id,
  required int takenAt,
}) async {
  if (id.isEmpty) return;
  PhotoLocator.request(id: id, takenAt: takenAt);
  if (!context.mounted) return;
  final nav = Navigator.of(context);
  if (nav.canPop()) nav.popUntil((route) => route.isFirst);
}
