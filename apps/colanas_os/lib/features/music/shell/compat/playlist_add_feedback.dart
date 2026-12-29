import 'api_base.dart';
import 'host.dart';
import 'i18n_music.dart';
import '../playlist/service/cola_playlist_api_service.dart';

/// 「加入歌单」统一反馈文案：请求失败给服务端/网络错误，成功但一首都没新增
/// 时明确提示已在歌单中，真正新增时告知新增数量。
String playListAddMessage(ApiResponse<PlayListAddResult> reply) {
  if (!reply.success) return reply.message ?? 'operation_failed'.tr;
  final added = reply.data?.added ?? 0;
  if (added <= 0) return 'music_playlist_added_none'.tr;
  return 'music_playlist_added_count'.trParams({'count': '$added'});
}