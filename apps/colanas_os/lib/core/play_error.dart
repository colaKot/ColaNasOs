/// 播放器的纯逻辑：日志脱敏与「解码器级失败」分类。
///
/// 这两个判定与 widget / 播放器实例无关，放在 `features/video/player_page.dart`
/// 里无法单测；抽出来后行为保持不变，页面只负责调用。
library;

/// 日志里只能出现协议与主机：短链令牌在 query 上，原样打出去等于泄露。
String redactedUrlForLog(String value) {
  final uri = Uri.tryParse(value);
  if (uri == null) return '<unparseable-url>';
  if (!uri.hasAuthority) return '<relative-url>';
  return uri
      .replace(userInfo: '', path: '', query: '', fragment: '')
      .toString();
}

/// 是否是「本机根本解不了」的显式解码器失败。
///
/// 命中后要落到转码兜底，而不是直接弹「播放失败」。
bool isExplicitDecoderOpenFailure(String message) {
  final m = message.toLowerCase();
  return m.contains('failed to recognize file format') ||
      m.contains('no video or audio streams') ||
      m.contains('no video tracks') ||
      m.contains('no decoder found') ||
      m.contains('no suitable decoder') ||
      m.contains('decoder not found') ||
      m.contains('decoder initialization') ||
      m.contains('decoder init') ||
      m.contains('decoding_failed') ||
      m.contains('error_code_decoding') ||
      m.contains('decoder_video_renderer') ||
      m.contains('format_supported=no') ||
      m.contains('unsupported format') ||
      m.contains('unsupported codec') ||
      m.contains('unknown codec') ||
      m.contains('failed to initialize video decoder') ||
      m.contains('error while decoding') ||
      // MKV 里 DV 配置只有 dvcC、没有 hvcC 时，Media3 解析器会抛这类异常；
      // 部分非标准封装还会在轨道校验阶段直接抛 IllegalStateException
      // （ERROR_CODE_FAILED_RUNTIME_CHECK: Unexpected runtime error），
      // 同样是「本机解不了」，必须落到转码兜底，而不是直接弹「播放失败」。
      m.contains('illegalargumentexception') ||
      m.contains('illegalstateexception') ||
      m.contains('error_code_failed_runtime_check');
}
