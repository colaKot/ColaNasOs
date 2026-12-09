import 'package:flutter/material.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/session.dart';
import 'photo_adaptive_image.dart';
import 'photo_locate.dart';
import 'photo_viewer_page.dart';

/// 那年今日（原「时光对照」）：同一个「月-日」，看人这些年的样子。
///
/// 两块内容：
///   1. **人物逐年对照** —— `/photo/time-contrast` 按人脸人数取前五的人，
///      每人一张卡，卡里把这个人在每一年这一天的代表照片横着排一排；
///   2. **这一天的所有年份**（`/photo/on-this-day`）—— 按年列缩略图。
///
/// 只认人脸：没有同一个人跨年份的照片时不做任何降级配对，只留一句说明。
/// 2026-12-09 用户定稿：改名「那年今日」，有几个人物就对比几个人物（前五、命名优先），
/// 每人逐年摆整张照片；首页看板与时间轴「今天」tab 都进这一页。
class PhotoTimeContrastPage extends StatefulWidget {
  const PhotoTimeContrastPage({super.key});

  @override
  State<PhotoTimeContrastPage> createState() => _PhotoTimeContrastPageState();
}

class _PhotoTimeContrastPageState extends State<PhotoTimeContrastPage> {
  late int _month;
  late int _day;
  bool _loading = true;
  String? _error;
  List<PhotoOnThisDayYear> _years = const [];
  PhotoTimeContrastResponse? _contrast;

  String _faceUrl(String id, {int size = 72}) =>
      '${ApiSession.instance.baseUrl}/api/v1/photo/face/image'
      '?id=${Uri.encodeComponent(id)}&size=$size';

  /// 人物展示名：优先人工命名，其次把人脸簇 id 缩短后作为「人物 xxxx」。
  String _personLabel(PhotoTimeContrastPerson? p) {
    final name = p?.name?.trim();
    if (name != null && name.isNotEmpty) return name;
    if (p == null) return tr('photo.timeContrast.unknownTarget');
    final id = p.id.length > 6 ? p.id.substring(0, 6) : p.id;
    return tr('photo.timeContrast.unnamedPerson', {'id': id});
  }

  /// 这一天里「人物对照」的卡片列表：每人一张，逐年横着排。
  List<Widget> _pairCards() {
    final c = _contrast;
    final pairs = c?.pairs ?? const <PhotoTimeContrastPair>[];
    if (c == null || pairs.isEmpty) {
      return [_pairHint(tr('photo.timeContrast.noFacePair'))];
    }
    return [
      for (final p in pairs) ...[
        _personCard(p),
        const SizedBox(height: NasTokens.spaceMd),
      ],
    ];
  }

  @override
  void initState() {
    super.initState();
    final now = DateTime.now();
    _month = now.month;
    _day = now.day;
    _load();
  }

  Future<void> _load() async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final client = ApiSession.instance.client;
      // 年份列表与人物对照互不依赖，一起发；对照接口失败也不该让整页空掉
      final pairFuture = client
          .photoTimeContrast(month: _month, day: _day)
          .then<PhotoTimeContrastResponse?>((v) => v, onError: (_) => null);
      final res = await client.photoOnThisDay(
        month: _month,
        day: _day,
        perYear: 120,
      );
      final pair = await pairFuture;
      if (!mounted) return;
      setState(() {
        _years = res.years.where((y) => y.items.isNotEmpty).toList();
        _contrast = pair;
        _loading = false;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _error = '$e';
        _loading = false;
      });
    }
  }

  void _open(List<PhotoItem> items, int index, String title) {
    if (items.isEmpty) return;
    Navigator.of(context).push(
      MaterialPageRoute<void>(
        builder: (_) =>
            PhotoViewerPage(items: items, initialIndex: index, title: title),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    return ListView(
      padding: const EdgeInsets.all(NasTokens.spaceLg),
      children: [
        _header(),
        const SizedBox(height: NasTokens.spaceLg),
        if (_loading)
          const Padding(
            padding: EdgeInsets.all(32),
            child: Center(child: CircularProgressIndicator()),
          )
        else if (_error != null)
          NasErrorState(message: _error!, onRetry: _load)
        else if (_years.length < 2)
          NasEmptyState(
            title: tr('photo.timeContrast.empty'),
            message: tr('photo.timeContrast.emptyHint'),
            icon: Icons.history,
          )
        else ...[
          ..._pairCards(),
          const SizedBox(height: NasTokens.spaceLg),
          Text(
            tr('photo.timeContrast.span', {'count': '${_years.length}'}),
            style: const TextStyle(fontSize: 15, fontWeight: FontWeight.w600),
          ),
          const SizedBox(height: NasTokens.spaceSm),
          for (final year in _years) ...[
            _yearRow(year),
            const SizedBox(height: NasTokens.spaceLg),
          ],
        ],
      ],
    );
  }

  Widget _header() {
    // 顶部说明卡走面板材质，不再用深色主题近黑的 surfaceContainerHigh
    final style = context.nasStyle;
    return Container(
      padding: const EdgeInsets.all(16),
      decoration: BoxDecoration(
        color: style.panelColor,
        borderRadius: BorderRadius.circular(14),
        border: Border.all(color: style.panelBorderColor),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            tr('photo.timeContrast.title'),
            style: const TextStyle(fontSize: 16, fontWeight: FontWeight.w600),
          ),
          const SizedBox(height: 4),
          Text(
            tr('photo.timeContrast.hint'),
            style: TextStyle(
              fontSize: NasTokens.fontCaption,
              color: context.nasTextSecondary,
            ),
          ),
          const SizedBox(height: 12),
          Wrap(
            spacing: 12,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text(tr('photo.timeContrast.pickDate')),
              DropdownButton<int>(
                value: _month,
                items: [
                  for (var m = 1; m <= 12; m++)
                    DropdownMenuItem(value: m, child: Text('$m')),
                ],
                onChanged: (v) {
                  if (v == null) return;
                  setState(() => _month = v);
                  _load();
                },
              ),
              DropdownButton<int>(
                value: _day,
                items: [
                  for (var d = 1; d <= 31; d++)
                    DropdownMenuItem(value: d, child: Text('$d')),
                ],
                onChanged: (v) {
                  if (v == null) return;
                  setState(() => _day = v);
                  _load();
                },
              ),
            ],
          ),
        ],
      ),
    );
  }

  /// 一个人一张卡：头像 + 名字 + 「这一天几张 · 共几年」+ 逐年横排的整张照片。
  Widget _personCard(PhotoTimeContrastPair p) {
    // 老服务端没有 sides：退回「最早 vs 最晚」两张
    final raw = p.sides;
    final sides = <PhotoTimeContrastSide>[
      ...(raw != null && raw.isNotEmpty ? raw : <PhotoTimeContrastSide>[
        p.left,
        p.right,
      ]),
    ].where((s) => s.year > 0).toList();
    if (sides.isEmpty) return const SizedBox.shrink();
    final label = _personLabel(p.person);
    final moreYears = p.moreYears ?? 0;
    // 卡片头像由服务端挑好（跨年份框最大最清晰的那张）；老服务端没有就用左图里的脸兜底
    final coverFaceId = p.person.coverFaceId ?? sides.first.avatarFaceId;

    return Container(
      padding: const EdgeInsets.all(14),
      decoration: BoxDecoration(
        color: context.nasStyle.panelColor,
        borderRadius: BorderRadius.circular(14),
        border: Border.all(color: context.nasStyle.panelBorderColor),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              _avatar(coverFaceId, 38),
              const SizedBox(width: 10),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      label,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: const TextStyle(
                        fontSize: 15,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                    const SizedBox(height: 2),
                    Text(
                      '${tr('photo.timeContrast.samePerson')} · '
                      '${tr('photo.timeContrast.personDay', {'count': '${p.photos}'})} · '
                      '${tr('photo.timeContrast.yearCount', {'count': '${p.years.length}'})}',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: 12,
                        color: context.nasTextSecondary,
                      ),
                    ),
                  ],
                ),
              ),
              const SizedBox(width: 8),
              Text(
                tr('photo.timeContrast.gap', {'count': '${p.gapYears}'}),
                style: TextStyle(fontSize: 12, color: context.nasTextSecondary),
              ),
            ],
          ),
          const SizedBox(height: 10),
          SizedBox(
            height: 172,
            child: ListView.separated(
              scrollDirection: Axis.horizontal,
              itemCount: sides.length,
              separatorBuilder: (_, _) => const SizedBox(width: 8),
              itemBuilder: (_, i) => _yearTile(sides[i]),
            ),
          ),
          if (moreYears > 0) ...[
            const SizedBox(height: 6),
            Text(
              tr('photo.timeContrast.moreYears', {'count': '$moreYears'}),
              style: TextStyle(
                fontSize: NasTokens.fontCaption,
                color: context.nasTextSecondary,
              ),
            ),
          ],
        ],
      ),
    );
  }

  /// 逐年一格：年份角标 + 这一年这一天的整张照片（按原始比例，不裁切）。
  Widget _yearTile(PhotoTimeContrastSide side) {
    return NasContextMenuRegion(
      longPressSheet: true,
      entries: [
        NasMenuEntry(
          label: tr('photo.timeContrast.open'),
          icon: Icons.open_in_full,
          onSelected: () => _openSide(side),
        ),
        photoLocateMenuEntryFor(
          context,
          id: side.item.id,
          takenAt: side.item.takenAt,
        ),
      ],
      child: GestureDetector(
        onTap: () => _openSide(side),
        child: Stack(
          children: [
            PhotoAdaptiveImage(
              path: side.item.path,
              width: side.item.width?.toDouble(),
              height: side.item.height?.toDouble(),
              minHeight: 172,
              maxHeight: 172,
              thumbSize: 640,
              borderRadius: NasTokens.radiusSm,
            ),
            Positioned(
              left: 6,
              top: 6,
              child: Container(
                padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 2),
                decoration: BoxDecoration(
                  color: Colors.black.withValues(alpha: 0.6),
                  borderRadius: BorderRadius.circular(20),
                ),
                child: Text(
                  '${side.year}',
                  style: const TextStyle(
                    fontSize: 11,
                    color: Colors.white,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget _avatar(String? faceId, double size) {
    final scheme = Theme.of(context).colorScheme;
    final empty = faceId == null || faceId.isEmpty;
    return Container(
      width: size,
      height: size,
      decoration: BoxDecoration(
        shape: BoxShape.circle,
        color: scheme.primary.withValues(alpha: 0.14),
        border: Border.all(
          color: scheme.primary.withValues(alpha: 0.55),
          width: 1.6,
        ),
      ),
      clipBehavior: Clip.antiAlias,
      child: empty
          ? Icon(
              Icons.person_outline,
              size: size * 0.6,
              color: context.nasTextSecondary,
            )
          : Image.network(
              _faceUrl(faceId, size: (size * 2.5).round()),
              headers: ApiSession.instance.authHeaders,
              fit: BoxFit.cover,
              errorBuilder: (_, _, _) => Icon(
                Icons.person_outline,
                size: size * 0.6,
                color: context.nasTextSecondary,
              ),
            ),
    );
  }

  Widget _pairHint(String text) {
    return Container(
      padding: const EdgeInsets.all(14),
      decoration: BoxDecoration(
        // 无对照提示卡：同上，面板材质
        color: context.nasStyle.panelColor,
        borderRadius: BorderRadius.circular(14),
        border: Border.all(color: context.nasStyle.panelBorderColor),
      ),
      child: Row(
        children: [
          Icon(Icons.info_outline, size: 18, color: context.nasTextSecondary),
          const SizedBox(width: 8),
          Expanded(
            child: Text(
              text,
              style: TextStyle(fontSize: 12, color: context.nasTextSecondary),
            ),
          ),
        ],
      ),
    );
  }

  void _openSide(PhotoTimeContrastSide side) {
    var items = <PhotoItem>[side.item];
    var index = 0;
    for (final y in _years) {
      if (y.year != side.year) continue;
      final i = y.items.indexWhere((it) => it.id == side.item.id);
      if (i >= 0) {
        items = y.items;
        index = i;
      }
      break;
    }
    _open(items, index, '${side.year}');
  }

  Widget _yearRow(PhotoOnThisDayYear year) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          children: [
            Text(
              '${year.year}',
              style: const TextStyle(fontSize: 14, fontWeight: FontWeight.w600),
            ),
            const Spacer(),
            Text(
              tr('photo.count', {'count': '${year.photoCount}'}),
              style: TextStyle(fontSize: 12, color: context.nasTextSecondary),
            ),
          ],
        ),
        const SizedBox(height: 6),
        _yearThumbs(year),
      ],
    );
  }

  /// 年份缩略图：横屏照片优先展示，每张按原始宽高比完整显示（不再统一裁成方块）。
  Widget _yearThumbs(PhotoOnThisDayYear year) {
    final wide = <int>[];
    final tall = <int>[];
    for (var i = 0; i < year.items.length; i++) {
      final it = year.items[i];
      final isWide =
          (it.width ?? 0) > 0 && (it.height ?? 0) > 0 && it.width! > it.height!;
      (isWide ? wide : tall).add(i);
    }
    final shown = [...wide, ...tall].take(6).toList();
    if (shown.isEmpty) return const SizedBox.shrink();

    return LayoutBuilder(
      builder: (context, c) {
        const cols = 6;
        const gap = 3.0;
        final tileW = ((c.maxWidth - gap * (cols - 1)) / cols)
            .clamp(40.0, 320.0)
            .toDouble();
        return Wrap(
          spacing: gap,
          runSpacing: gap,
          children: [
            for (final i in shown)
              SizedBox(
                width: tileW,
                child: PhotoAdaptiveImage(
                  path: year.items[i].path,
                  width: year.items[i].width?.toDouble(),
                  height: year.items[i].height?.toDouble(),
                  minHeight: tileW * 0.6,
                  maxHeight: tileW * 1.8,
                  thumbSize: 320,
                  borderRadius: NasTokens.radiusSm,
                  onTap: () => _open(year.items, i, '${year.year}'),
                ),
              ),
          ],
        );
      },
    );
  }
}
