import 'package:nas_core/nas_core.dart';

/// 音乐模块文案：统一走 contracts/i18n.json（zh-CN / en-US）。
/// 键名保持历史写法 `'music_xxx'.tr`，调用点无需改动。
extension MusicCompatTr on String {
  String get tr => I18n.instance.tr(this);
}
