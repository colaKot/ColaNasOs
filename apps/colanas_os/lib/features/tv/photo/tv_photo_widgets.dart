import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_media/nas_media.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../../core/session.dart';
import '../../photo/photo_media.dart';
import '../tv_focus.dart';
import 'tv_photo_feed.dart';

/// TV 相册的通用小部件：缩略图 URL、瓦片、角标、货架卡片、骨架条。
///
/// 视觉口径对齐设计稿 §5：暗色面板 + 主色焦点环（沿用 [TvFocusCard]），
/// 瓦片 4:3 圆角 14，视频 / 实况角标不可聚焦。

MediaUrls get _media => MediaUrls(ApiSession.instance.baseUrl);

String tvThumbUrl(PhotoItem item, {int size = 320}) =>
    _media.thumbnail(item.path, size: size, at: posterSeekOf(item));

String tvLargeThumbUrl(PhotoItem item, {int size = 1600}) =>
    _media.thumbnail(item.path, size: size);

String tvFilePathUrl(PhotoItem item) => _media.file(item.path);

String tvThumbUrlOfPath(String path, {int size = 320}) =>
    _media.thumbnail(path, size: size);

String tvFaceImageUrl(String? coverFaceId, {int size = 320}) {
  final base = ApiSession.instance.baseUrl;
  return '$base/api/v1/photo/face/image?id=${Uri.encodeComponent(coverFaceId ?? '')}&size=$size';
}

// ---------------------------------------------------------------------------
// 照片瓦片（网格 / 查看器共用的角标口径）
// ---------------------------------------------------------------------------

class TvPhotoBadge extends StatelessWidget {
  const TvPhotoBadge({super.key, this.icon, required this.text});

  final IconData? icon;
  final String text;

  @override
  Widget build(BuildContext context) {
    final m = TvMetricsScope.of(context);
    return DecoratedBox(
      decoration: BoxDecoration(
        color: Colors.black.withValues(alpha: 0.62),
        borderRadius: BorderRadius.circular(m.px(7)),
      ),
      child: Padding(
        padding: EdgeInsets.symmetric(
          horizontal: m.px(7),
          vertical: m.px(3),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            if (icon != null) ...[
              Icon(icon, size: m.px(12), color: Colors.white),
              SizedBox(width: m.px(3)),
            ],
            Text(
              text,
              style: TextStyle(
                fontSize: m.px(11),
                fontWeight: FontWeight.w600,
                color: Colors.white,
                height: 1.1,
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// 4:3 瓦片视觉（无焦点逻辑，由外层 `TvFocusCard` 包住）。
class TvPhotoTileView extends StatelessWidget {
  const TvPhotoTileView({
    super.key,
    required this.item,
    required this.width,
    required this.height,
    this.thumbSize = 320,
  });

  final PhotoItem item;
  final double width;
  final double height;
  final int thumbSize;

  @override
  Widget build(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final scheme = Theme.of(context).colorScheme;
    return ClipRRect(
      borderRadius: BorderRadius.circular(m.px(14)),
      child: SizedBox(
        width: width,
        height: height,
        child: Stack(
          fit: StackFit.expand,
          children: [
            ColoredBox(color: scheme.onSurface.withValues(alpha: 0.07)),
            Image.network(
              tvThumbUrl(item, size: thumbSize),
              headers: ApiSession.instance.authHeaders,
              fit: BoxFit.cover,
              cacheWidth: thumbSize,
              gaplessPlayback: true,
              errorBuilder: (_, _, _) => Center(
                child: Icon(
                  Icons.broken_image_outlined,
                  size: m.px(28),
                  color: scheme.onSurfaceVariant,
                ),
              ),
            ),
            if (isLiveItem(item))
              Positioned(
                left: m.px(7),
                top: m.px(7),
                child: TvPhotoBadge(
                  icon: Icons.motion_photos_on_outlined,
                  text: tr('tv.photo.timeline.badgeLive'),
                ),
              ),
            if (isVideoItem(item))
              Positioned(
                right: m.px(7),
                bottom: m.px(7),
                child: TvPhotoBadge(
                  icon: Icons.play_arrow_rounded,
                  text: tvFormatDuration(item.durationMs ?? 0),
                ),
              ),
          ],
        ),
      ),
    );
  }
}

/// 一行灰色骨架（分块加载用，不转圈整页）。
class TvSkeletonBar extends StatelessWidget {
  const TvSkeletonBar({super.key, required this.height, this.width});

  final double height;
  final double? width;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return Container(
      width: width,
      height: height,
      decoration: BoxDecoration(
        color: scheme.onSurface.withValues(alpha: 0.08),
        borderRadius: BorderRadius.circular(10),
      ),
    );
  }
}

/// 行尾可聚焦入口卡（全部 / 时间轴）。与同排卡片同宽同高。
class TvEntryCard extends StatelessWidget {
  const TvEntryCard({
    super.key,
    this.focusNode,
    required this.width,
    required this.height,
    required this.icon,
    required this.title,
    this.subtitle,
    required this.onTap,
  });

  final FocusNode? focusNode;
  final double width;
  final double height;
  final IconData icon;
  final String title;
  final String? subtitle;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final scheme = Theme.of(context).colorScheme;
    return TvFocusCard(
      focusNode: focusNode,
      onTap: onTap,
      radius: m.px(16),
      child: Container(
        width: width,
        height: height,
        decoration: BoxDecoration(
          color: scheme.onSurface.withValues(alpha: 0.05),
          borderRadius: BorderRadius.circular(m.px(16)),
          border: Border.all(color: scheme.onSurface.withValues(alpha: 0.09)),
        ),
        child: Column(
          mainAxisAlignment: MainAxisAlignment.center,
          children: [
            Container(
              width: m.px(46),
              height: m.px(46),
              decoration: BoxDecoration(
                color: scheme.primary.withValues(alpha: 0.16),
                shape: BoxShape.circle,
              ),
              child: Icon(icon, size: m.px(24), color: scheme.primary),
            ),
            SizedBox(height: m.px(10)),
            Text(
              title,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(
                fontSize: m.px(16),
                fontWeight: FontWeight.w700,
                color: scheme.onSurface,
              ),
            ),
            if (subtitle != null) ...[
              SizedBox(height: m.px(4)),
              Text(
                subtitle!,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  fontSize: m.px(12),
                  color: scheme.onSurfaceVariant,
                ),
              ),
            ],
          ],
        ),
      ),
    );
  }
}

/// 旅程元信息：`5 天 4 夜 · 500 km · 8 站 · 95 张`（一日游显示「一日」）。
String tvJourneySpanLabel(PhotoJourneyTripSummary trip) {
  if (trip.oneDay || trip.days <= 1) return tr('tv.photo.journey.oneDay');
  return tr('tv.photo.journey.daysNights', {
    'days': trip.days,
    'nights': trip.nights,
  });
}

String tvJourneyMetaLabel(PhotoJourneyTripSummary trip) {
  final km = trip.km >= 100
      ? trip.km.toStringAsFixed(0)
      : trip.km.toStringAsFixed(1);
  return tr('tv.photo.journey.meta', {
    'span': tvJourneySpanLabel(trip),
    'km': km,
    'stops': trip.stopCount,
    'photos': trip.photoCount,
  });
}

/// 旅程 16:9 封面卡（首页最近旅程 + 旅程列表共用）。
class TvJourneyCard extends StatelessWidget {
  const TvJourneyCard({
    super.key,
    required this.trip,
    required this.width,
    required this.height,
    this.focusNode,
    this.onTap,
    this.showMeta = true,
  });

  final PhotoJourneyTripSummary trip;
  final double width;
  final double height;
  final FocusNode? focusNode;
  final VoidCallback? onTap;
  final bool showMeta;

  @override
  Widget build(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final scheme = Theme.of(context).colorScheme;
    return TvFocusCard(
      focusNode: focusNode,
      onTap: onTap,
      radius: m.px(16),
      child: ClipRRect(
        borderRadius: BorderRadius.circular(m.px(16)),
        child: SizedBox(
          width: width,
          height: height,
          child: Stack(
            fit: StackFit.expand,
            children: [
              ColoredBox(color: scheme.onSurface.withValues(alpha: 0.07)),
              if (trip.coverPath.isNotEmpty)
                Image.network(
                  tvThumbUrlOfPath(trip.coverPath, size: 720),
                  headers: ApiSession.instance.authHeaders,
                  fit: BoxFit.cover,
                  cacheWidth: 720,
                  gaplessPlayback: true,
                  errorBuilder: (_, _, _) => const SizedBox.shrink(),
                ),
              DecoratedBox(
                decoration: BoxDecoration(
                  gradient: LinearGradient(
                    begin: Alignment.topCenter,
                    end: Alignment.bottomCenter,
                    colors: [
                      Colors.transparent,
                      Colors.black.withValues(alpha: 0.78),
                    ],
                    stops: const [0.42, 1.0],
                  ),
                ),
              ),
              Positioned(
                left: m.px(14),
                right: m.px(14),
                bottom: m.px(12),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Text(
                      trip.title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: m.px(18),
                        fontWeight: FontWeight.w800,
                        color: Colors.white,
                      ),
                    ),
                    SizedBox(height: m.px(3)),
                    Text(
                      tvDateRangeLabel(trip.startAt, trip.endAt),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: m.px(12),
                        color: Colors.white.withValues(alpha: 0.78),
                      ),
                    ),
                    if (showMeta) ...[
                      SizedBox(height: m.px(2)),
                      Text(
                        tvJourneyMetaLabel(trip),
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          fontSize: m.px(12),
                          fontWeight: FontWeight.w600,
                          color: Colors.white.withValues(alpha: 0.92),
                        ),
                      ),
                    ],
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// 首页 Hero：最近旅程（整行大图 + 左侧黑渐变 + 42px 大标题）。
class TvJourneyHeroCard extends StatelessWidget {
  const TvJourneyHeroCard({
    super.key,
    required this.trip,
    this.focusNode,
    this.onTap,
  });

  final PhotoJourneyTripSummary trip;
  final FocusNode? focusNode;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final scheme = Theme.of(context).colorScheme;
    return TvFocusCard(
      focusNode: focusNode,
      onTap: onTap,
      radius: m.px(22),
      child: ClipRRect(
        borderRadius: BorderRadius.circular(m.px(22)),
        child: SizedBox(
          height: m.px(280),
          width: double.infinity,
          child: Stack(
            fit: StackFit.expand,
            children: [
              ColoredBox(color: scheme.onSurface.withValues(alpha: 0.07)),
              if (trip.coverPath.isNotEmpty)
                Image.network(
                  tvThumbUrlOfPath(trip.coverPath, size: 1024),
                  headers: ApiSession.instance.authHeaders,
                  fit: BoxFit.cover,
                  cacheWidth: 1024,
                  gaplessPlayback: true,
                  errorBuilder: (_, _, _) => const SizedBox.shrink(),
                ),
              DecoratedBox(
                decoration: BoxDecoration(
                  gradient: LinearGradient(
                    begin: Alignment.centerLeft,
                    end: Alignment.centerRight,
                    colors: [
                      Colors.black.withValues(alpha: 0.82),
                      Colors.black.withValues(alpha: 0.36),
                      Colors.transparent,
                    ],
                    stops: const [0.0, 0.55, 1.0],
                  ),
                ),
              ),
              Positioned(
                left: m.px(28),
                bottom: m.px(24),
                right: m.px(28),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Text(
                      tr('tv.photo.home.heroSub'),
                      style: TextStyle(
                        fontSize: m.px(14),
                        fontWeight: FontWeight.w700,
                        color: const Color(0xFF9CC0FF),
                        letterSpacing: 1.2,
                      ),
                    ),
                    SizedBox(height: m.px(6)),
                    Text(
                      trip.title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: m.px(42),
                        fontWeight: FontWeight.w900,
                        color: Colors.white,
                        height: 1.1,
                      ),
                    ),
                    SizedBox(height: m.px(8)),
                    Text(
                      '${trip.origin.name} → ${trip.destination.name}',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: m.px(17),
                        color: Colors.white.withValues(alpha: 0.86),
                      ),
                    ),
                    SizedBox(height: m.px(4)),
                    Text(
                      '${tvDateRangeLabel(trip.startAt, trip.endAt)} · ${tvJourneyMetaLabel(trip)}',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: m.px(14),
                        color: Colors.white.withValues(alpha: 0.78),
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// 圆形人物头像：优先人脸特写（有 coverFaceId 时），否则照片缩略图，再失败首字。
class TvPersonAvatar extends StatelessWidget {
  const TvPersonAvatar({
    super.key,
    required this.name,
    this.faceId,
    this.coverPath,
    required this.size,
  });

  final String name;
  final String? faceId;
  final String? coverPath;
  final double size;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final headers = ApiSession.instance.authHeaders;
    Widget fallback() => Container(
      color: Color.lerp(scheme.primary, scheme.surface, 0.45),
      alignment: Alignment.center,
      child: Text(
        name.isEmpty ? '?' : name.characters.first,
        style: TextStyle(
          fontSize: size * 0.42,
          fontWeight: FontWeight.w800,
          color: Colors.white,
        ),
      ),
    );
    final url = (faceId != null && faceId!.isNotEmpty)
        ? tvFaceImageUrl(faceId, size: 320)
        : (coverPath != null && coverPath!.isNotEmpty)
        ? tvThumbUrlOfPath(coverPath!, size: 320)
        : null;
    return ClipOval(
      child: SizedBox(
        width: size,
        height: size,
        child: url == null
            ? fallback()
            : Image.network(
                url,
                headers: headers,
                fit: BoxFit.cover,
                cacheWidth: 320,
                gaplessPlayback: true,
                errorBuilder: (_, _, _) => fallback(),
              ),
      ),
    );
  }
}

/// 人物卡（首页人物排：圆形头像 150 + 名字 + 张数）。
class TvPersonCard extends StatelessWidget {
  const TvPersonCard({
    super.key,
    required this.name,
    required this.count,
    this.faceId,
    this.coverPath,
    this.focusNode,
    this.onTap,
    this.width,
    this.avatarSize,
  });

  final String name;
  final int count;
  final String? faceId;
  final String? coverPath;
  final FocusNode? focusNode;
  final VoidCallback? onTap;
  final double? width;
  final double? avatarSize;

  @override
  Widget build(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final scheme = Theme.of(context).colorScheme;
    final avatar = avatarSize ?? m.px(150);
    final w = width ?? m.px(176);
    return TvFocusCard(
      focusNode: focusNode,
      onTap: onTap,
      radius: m.px(16),
      child: SizedBox(
        width: w,
        child: Padding(
          padding: EdgeInsets.symmetric(
            horizontal: m.px(8),
            vertical: m.px(8),
          ),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              TvPersonAvatar(
                name: name,
                faceId: faceId,
                coverPath: coverPath,
                size: avatar,
              ),
              SizedBox(height: m.px(10)),
              Text(
                name,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  fontSize: m.px(17),
                  fontWeight: FontWeight.w700,
                  color: scheme.onSurface,
                ),
              ),
              SizedBox(height: m.px(3)),
              Text(
                tr('tv.photo.people.photosCount', {'count': count}),
                maxLines: 1,
                style: TextStyle(
                  fontSize: m.px(13),
                  color: scheme.onSurfaceVariant,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// 那年今日年份卡：最多 3 图拼贴 + 底部黑渐变 + 年份/张数。
class TvOnThisDayCard extends StatelessWidget {
  const TvOnThisDayCard({
    super.key,
    required this.year,
    required this.count,
    required this.items,
    required this.width,
    required this.height,
    this.focusNode,
    this.onTap,
  });

  final int year;
  final int count;
  final List<PhotoItem> items;
  final double width;
  final double height;
  final FocusNode? focusNode;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final scheme = Theme.of(context).colorScheme;
    Widget cell(PhotoItem? item) => Expanded(
      child: item == null
          ? ColoredBox(color: scheme.onSurface.withValues(alpha: 0.07))
          : Image.network(
              tvThumbUrl(item, size: 320),
              headers: ApiSession.instance.authHeaders,
              fit: BoxFit.cover,
              cacheWidth: 320,
              gaplessPlayback: true,
              errorBuilder: (_, _, _) => ColoredBox(
                color: scheme.onSurface.withValues(alpha: 0.07),
              ),
            ),
    );
    final pics = items.take(3).toList();
    return TvFocusCard(
      focusNode: focusNode,
      onTap: onTap,
      radius: m.px(16),
      child: ClipRRect(
        borderRadius: BorderRadius.circular(m.px(16)),
        child: SizedBox(
          width: width,
          height: height,
          child: Stack(
            fit: StackFit.expand,
            children: [
              Row(
                children: [
                  for (var i = 0; i < 3; i += 1) ...[
                    if (i > 0) SizedBox(width: m.px(2)),
                    cell(i < pics.length ? pics[i] : null),
                  ],
                ],
              ),
              DecoratedBox(
                decoration: BoxDecoration(
                  gradient: LinearGradient(
                    begin: Alignment.topCenter,
                    end: Alignment.bottomCenter,
                    colors: [
                      Colors.transparent,
                      Colors.black.withValues(alpha: 0.76),
                    ],
                    stops: const [0.4, 1.0],
                  ),
                ),
              ),
              Positioned(
                left: m.px(12),
                right: m.px(12),
                bottom: m.px(10),
                child: Row(
                  crossAxisAlignment: CrossAxisAlignment.end,
                  children: [
                    Text(
                      '$year',
                      style: TextStyle(
                        fontSize: m.px(24),
                        fontWeight: FontWeight.w900,
                        color: Colors.white,
                        height: 1.0,
                      ),
                    ),
                    SizedBox(width: m.px(8)),
                    Expanded(
                      child: Padding(
                        padding: EdgeInsets.only(bottom: m.px(2)),
                        child: Text(
                          tr('tv.photo.common.count', {'count': count}),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            fontSize: m.px(13),
                            fontWeight: FontWeight.w600,
                            color: Colors.white.withValues(alpha: 0.85),
                          ),
                        ),
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// 通用空态 / 错误态包装（统一 padding，避免各页自己算）。
class TvPhotoStatePane extends StatelessWidget {
  const TvPhotoStatePane({
    super.key,
    required this.child,
  });

  final Widget child;

  @override
  Widget build(BuildContext context) {
    return Center(child: child);
  }
}

/// 可复用的「加载失败，按 OK 重试」行（可聚焦卡片）。
class TvPhotoRetryRow extends StatelessWidget {
  const TvPhotoRetryRow({
    super.key,
    required this.label,
    required this.onRetry,
    this.focusNode,
  });

  final String label;
  final VoidCallback onRetry;
  final FocusNode? focusNode;

  @override
  Widget build(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final scheme = Theme.of(context).colorScheme;
    return Center(
      child: TvFocusCard(
        focusNode: focusNode,
        onTap: onRetry,
        radius: m.px(12),
        focusScale: 1.04,
        child: Container(
          padding: EdgeInsets.symmetric(
            horizontal: m.px(22),
            vertical: m.px(12),
          ),
          decoration: BoxDecoration(
            color: scheme.onSurface.withValues(alpha: 0.07),
            borderRadius: BorderRadius.circular(m.px(12)),
          ),
          child: Text(
            label,
            style: TextStyle(
              fontSize: m.px(15),
              fontWeight: FontWeight.w600,
              color: scheme.onSurface,
            ),
          ),
        ),
      ),
    );
  }
}