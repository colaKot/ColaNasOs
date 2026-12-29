import 'package:material_ui/material_ui.dart';

import '../tokens.dart';

/// 按图片地址净化请求头：外链（与当前 API 服务不同源的绝对地址）去掉
/// `Authorization` 等鉴权头，避免浏览器 CORS 预检直接拦截（TMDB / 豆瓣等
/// 公共图片 CDN 不允许 `Authorization` 请求头）；相对地址与服务同源地址照常携带。
Map<String, String> sanitizeImageHeaders(
  String url,
  Map<String, String> headers, {
  String? apiBaseUrl,
}) {
  if (headers.isEmpty) return headers;
  final uri = Uri.tryParse(url.trim());
  if (uri == null || !uri.hasScheme || uri.host.isEmpty) return headers;
  if (uri.scheme != 'http' && uri.scheme != 'https') return headers;
  final baseRaw = (apiBaseUrl ?? '').trim();
  final base = baseRaw.isEmpty ? Uri.base : Uri.tryParse(baseRaw);
  if (base != null &&
      base.hasScheme &&
      base.host.isNotEmpty &&
      (base.scheme == 'http' || base.scheme == 'https') &&
      uri.origin == base.origin) {
    return headers;
  }
  var stripped = false;
  final out = <String, String>{};
  headers.forEach((k, v) {
    if (k.toLowerCase() == 'authorization') {
      stripped = true;
    } else {
      out[k] = v;
    }
  });
  return stripped ? out : headers;
}

/// 封面图（网络图）：统一认证头、缓存宽度、圆角与占位/错误态。
///
/// 相册、海报、专辑封面、书封都用它，避免每页各写一份 errorBuilder。
///
/// [fallbackUrl] 是一次性降级地址：首图 404 / 503（服务端缩略图不可用、
/// 这一集没有刮削海报）时自动换它再试一次，仍失败才画占位。
/// 影视卡拿「服务端抽帧」做兜底 —— 整排空白灰块比一张裁过的剧照难看得多。
class NasCoverImage extends StatefulWidget {
  const NasCoverImage({
    super.key,
    required this.url,
    this.fallbackUrl,
    this.headers = const {},
    this.fallbackText,
    this.icon = Icons.image_outlined,
    this.fit = BoxFit.cover,
    this.alignment = Alignment.center,
    this.cacheWidth,
    this.borderRadius = NasTokens.radiusSm,
  });

  final String? url;

  /// 当前 API 服务地址（由 App 会话层注入）。外链图片自动不带鉴权头：
  /// 判定同源需要知道服务 origin，见 [sanitizeImageHeaders]。
  static String apiBaseUrl = '';

  /// 按图片地址净化请求头；跨域外链去掉 `Authorization`。
  static Map<String, String> headersForUrl(
    String url,
    Map<String, String> headers,
  ) => sanitizeImageHeaders(url, headers, apiBaseUrl: apiBaseUrl);

  /// 首图失败后换这一张（只降级一次，不做无限重试）
  final String? fallbackUrl;

  final Map<String, String> headers;
  final String? fallbackText;
  final IconData icon;
  final BoxFit fit;

  /// `cover` 裁切时的取景位置：日本片库的 `-poster.jpg` 是横向整张封面图，
  /// 竖版位要取**最右边**（正面封面），默认居中会把中间截图裁出来。
  final Alignment alignment;
  final int? cacheWidth;
  final double borderRadius;

  @override
  State<NasCoverImage> createState() => _NasCoverImageState();
}

class _NasCoverImageState extends State<NasCoverImage> {
  /// 已经降级到 fallbackUrl
  bool _fellBack = false;

  @override
  void didUpdateWidget(covariant NasCoverImage oldWidget) {
    super.didUpdateWidget(oldWidget);
    // 列表复用同一位置换了条目：重置降级状态，否则新卡会一直显示旧兜底图
    if (oldWidget.url != widget.url) _fellBack = false;
  }

  String? get _src => _fellBack ? (widget.fallbackUrl ?? widget.url) : widget.url;

  @override
  Widget build(BuildContext context) {
    final src = _src;
    return ClipRRect(
      borderRadius: BorderRadius.circular(widget.borderRadius),
      child: src == null || src.isEmpty
          ? _placeholder(context)
          : Image.network(
              src,
              // 换地址后不能让 Image 复用上一个 URL 的解码结果
              key: ValueKey<String>(src),
              fit: widget.fit,
              alignment: widget.alignment,
              cacheWidth: widget.cacheWidth,
              headers: NasCoverImage.headersForUrl(src, widget.headers),
              errorBuilder: (context, error, stack) {
                final fallback = widget.fallbackUrl;
                if (!_fellBack && fallback != null && fallback.isNotEmpty) {
                  // 下一帧再切：在 build 过程中 setState 会报错
                  WidgetsBinding.instance.addPostFrameCallback((_) {
                    if (mounted) setState(() => _fellBack = true);
                  });
                  return ColoredBox(
                    color: Theme.of(context).colorScheme.surfaceContainerHighest,
                  );
                }
                return _placeholder(context);
              },
              loadingBuilder: (context, child, progress) {
                if (progress == null) return child;
                return ColoredBox(
                  color: Theme.of(context).colorScheme.surfaceContainerHighest,
                  child: const Center(
                    child: SizedBox(
                      width: 18,
                      height: 18,
                      child: CircularProgressIndicator(strokeWidth: 2),
                    ),
                  ),
                );
              },
            ),
    );
  }

  Widget _placeholder(BuildContext context) {
    // 占位底色/文字都取主题色：tokens 的 colorSurfaceAlt 是暗色取值，浅色下是黑块
    final scheme = Theme.of(context).colorScheme;
    final text = widget.fallbackText?.trim();
    return ColoredBox(
      color: scheme.surfaceContainerHighest,
      child: Center(
        child: text != null && text.isNotEmpty
            ? Text(
                text.substring(0, 1),
                style: TextStyle(
                  fontSize: NasTokens.fontHeadline,
                  color: scheme.onSurfaceVariant,
                ),
              )
            : Icon(
                widget.icon,
                size: 36,
                color: scheme.onSurfaceVariant,
              ),
      ),
    );
  }
}
