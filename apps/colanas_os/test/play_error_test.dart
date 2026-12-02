import 'package:flutter_test/flutter_test.dart';
import 'package:colanas_os/core/play_error.dart';

/// 播放器纯逻辑：日志脱敏 + 解码器失败分类。
///
/// 分类判错的两个方向都有代价：
/// - 漏判 ⇒ 本机解不了的片源直接弹「播放失败」，用户不知道还能转码；
/// - 误判 ⇒ 普通网络错误被当成解码问题，白白重建转码会话。
void main() {
  group('redactedUrlForLog', () {
    test('去掉 query（短期令牌）与 path', () {
      final redacted = redactedUrlForLog(
        'https://nas.example.com:7788/api/v1/video/stream?token=secret&x=1#t=10',
      );
      // 现有实现只清空内容、保留 `?`/`#` 分隔符；这里连同它一起钉住。
      expect(redacted, 'https://nas.example.com:7788?#');
      expect(redacted, isNot(contains('secret')));
      expect(redacted, isNot(contains('/api/')));
    });

    test('相对地址不泄露任何片段', () {
      expect(
        redactedUrlForLog('/api/v1/video/stream?token=secret'),
        '<relative-url>',
      );
    });
  });

  group('isExplicitDecoderOpenFailure', () {
    test('大小写不敏感命中常见解码器失败文案', () {
      expect(isExplicitDecoderOpenFailure('Failed to recognize file format'), isTrue);
      expect(isExplicitDecoderOpenFailure('No suitable decoder found'), isTrue);
      expect(isExplicitDecoderOpenFailure('decoder initialization failed'), isTrue);
      expect(isExplicitDecoderOpenFailure('ERROR_CODE_FAILED_RUNTIME_CHECK'), isTrue);
      expect(isExplicitDecoderOpenFailure('IllegalStateException: boom'), isTrue);
    });

    test('网络类错误不算解码失败', () {
      expect(isExplicitDecoderOpenFailure('SocketException: connection reset'), isFalse);
      expect(isExplicitDecoderOpenFailure('request timeout'), isFalse);
      expect(isExplicitDecoderOpenFailure(''), isFalse);
    });
  });
}
