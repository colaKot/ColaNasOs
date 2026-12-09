import 'package:flutter/material.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/session.dart';
import 'photo_adaptive_image.dart';
import 'photo_viewer_page.dart';

/// 时光对照：同一个「月-日」在不同年份的照片并排看。
///
/// 年份列表复用 `/photo/on-this-day`；「同一个人」的对照来自
/// `/photo/time-contrast`：它按这一天出现的人脸数量取**前五个人**，
/// 每人给最早 / 最晚一年里最清晰的一张。
///
/// 只认人脸：没有同一个人跨年份的照片时不做任何降级配对
/// （2026-12-09 用户要求：宁可只列年份，也别把两张毫无关系、连脸都没有的照片
/// 并排放成「对照」）。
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

  PhotoTimeContrastSide? _side(dynamic v) => v is Map
      ? PhotoTimeContrastSide.fromJson(Map<String, dynamic>.from(v))
      : null;

  /// 人物展示名：优先人工命名，其次把人脸簇 id 缩短后作为「人物 xxxx」。
  String _personLabel(PhotoTimeContrastPerson? p) {
    final name = p?.name?.trim();
    if (name != null && name.isNotEmpty) return name;
    if (p == null) return tr('photo.timeContrast.unknownTarget');
    final id = p.id.length > 6 ? p.id.substring(0, 6) : p.id;
    return tr('photo.timeContrast.unnamedPerson', {'id': id});
  }

  String _faceName(PhotoTimeContrastFace f) {
    final name = f.name?.trim();
    return name != null && name.isNotEmpty
        ? name
        : tr('photo.timeContrast.unnamed');
  }

  String _faceNames(PhotoTimeContrastSide side) {
    if (side.faces.isEmpty) return tr('photo.timeContrast.noFace');
    final names = side.faces.map(_faceName).join(' · ');
    final extra = side.faceCount - side.faces.length;
    if (extra <= 0) return names;
    return '$names · ${tr('photo.timeContrast.moreFaces', {'count': '$extra'})}';
  }

  /// 这一天里「人物对照」的卡片列表。
  ///
  /// 服务端只回人脸前五的人（每人最早 vs 最晚一年）；一条都没有时给一句说明，
  /// 下面的年份列表照常显示 —— 宁可不显示对照，也不摆两张无关的照片。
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
      // 年份列表与配对信息互不依赖，一起发；配对接口失败也不该让整页空掉
      final pairFuture = client.photoTimeContrast(
        month: _month,
        day: _day,
      ).then<PhotoTimeContrastResponse?>((v) => v, onError: (_) => null);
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
        builder: (_) => PhotoViewerPage(
          items: items,
          initialIndex: index,
          title: title,
        ),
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
            style: TextStyle(fontSize: NasTokens.fontCaption, color: context.nasTextSecondary),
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

  /// 一个人一张卡：头像 + 名字 + 「这一天几张 · 相隔几年」+ 最早 / 最晚两年并排。
  Widget _personCard(PhotoTimeContrastPair p) {
    final left = _side(p.left);
    final right = _side(p.right);
    if (left == null || right == null) return const SizedBox.shrink();
    final label = _personLabel(p.person);
    // 头像优先取「就是这个人」的那张脸，实在没有再用照片里最清晰的一张三
    PhotoTimeContrastFace? avatar;
    for (final f in [...left.faces, ...right.faces]) {
      if (f.clusterId != null && f.clusterId == p.person.id) {
        avatar = f;
        break;
      }
    }
    avatar ??= left.faces.isNotEmpty
        ? left.faces.first
        : (right.faces.isNotEmpty ? right.faces.first : null);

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
              _avatar(avatar, 34),
              const SizedBox(width: 8),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      label,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: const TextStyle(fontWeight: FontWeight.w600),
                    ),
                    const SizedBox(height: 2),
                    Text(
                      '${tr('photo.timeContrast.samePerson')} · '
                      '${tr('photo.timeContrast.personDay', {'count': '${p.photos}'})}',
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
          Row(
            children: [
              Expanded(
                child: _contrastTile(left, tr('photo.timeContrast.earliest')),
              ),
              const SizedBox(width: 10),
              Expanded(
                child: _contrastTile(right, tr('photo.timeContrast.latest')),
              ),
            ],
          ),
        ],
      ),
    );
  }

  Widget _avatar(PhotoTimeContrastFace? face, double size) {
    final scheme = Theme.of(context).colorScheme;
    return Container(
      width: size,
      height: size,
      decoration: BoxDecoration(
        shape: BoxShape.circle,
        border: Border.all(color: scheme.primary.withValues(alpha: 0.55), width: 1.6),
      ),
      clipBehavior: Clip.antiAlias,
      child: face == null
          ? Icon(Icons.person_outline, size: size * 0.6, color: context.nasTextSecondary)
          : Image.network(
              _faceUrl(face.id, size: (size * 2).round()),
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
        border: Border.all(
          color: context.nasStyle.panelBorderColor,
        ),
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

  Widget _contrastTile(PhotoTimeContrastSide side, String label) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        GestureDetector(
          onTap: () => _openSide(side),
          // 不再写死 1:1 + cover：按照片原始宽高比自适应，整张完整显示。
          child: Stack(
            children: [
              PhotoAdaptiveImage(
                path: side.item.path,
                width: side.item.width?.toDouble(),
                height: side.item.height?.toDouble(),
                minHeight: 180,
                maxHeight: 420,
                thumbSize: 640,
                borderRadius: NasTokens.radiusSm,
              ),
              if (side.faces.isNotEmpty)
                Positioned(
                  left: 6,
                  bottom: 6,
                  child: _faceStrip(side),
                ),
            ],
          ),
        ),
        const SizedBox(height: 6),
        Text(
          '$label · ${side.year}',
          style: const TextStyle(fontSize: 12, fontWeight: FontWeight.w500),
        ),
        const SizedBox(height: 2),
        Text(
          _faceNames(side),
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: TextStyle(fontSize: 11, color: context.nasTextSecondary),
        ),
      ],
    );
  }

  /// 照片左下角的头像条：最多三个，再多人用 +N 表示。
  Widget _faceStrip(PhotoTimeContrastSide side) {
    final extra = side.faceCount - side.faces.length;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 3),
      decoration: BoxDecoration(
        color: Colors.black.withValues(alpha: 0.55),
        borderRadius: BorderRadius.circular(20),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          for (final f in side.faces) ...[
            Tooltip(
              message: _faceName(f),
              child: Container(
                width: 28,
                height: 28,
                decoration: BoxDecoration(
                  shape: BoxShape.circle,
                  border: Border.all(color: Colors.white70, width: 1.2),
                ),
                child: ClipOval(
                  child: Image.network(
                    _faceUrl(f.id),
                    headers: ApiSession.instance.authHeaders,
                    fit: BoxFit.cover,
                    errorBuilder: (_, _, _) => const ColoredBox(
                      color: Color(0x33000000),
                      child: Icon(Icons.person, size: 15, color: Colors.white70),
                    ),
                  ),
                ),
              ),
            ),
            const SizedBox(width: 4),
          ],
          if (extra > 0)
            Text(
              '+$extra',
              style: const TextStyle(fontSize: 11, color: Colors.white),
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
      final isWide = (it.width ?? 0) > 0 && (it.height ?? 0) > 0 && it.width! > it.height!;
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
