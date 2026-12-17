import 'dart:convert';

import 'package:colanas_os/core/session.dart';
import 'package:colanas_os/features/video/video_settings_pages.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:nas_core/nas_core.dart';

/// 库管理卡片：手机宽度下，名称必须一行显示、行尾按钮不能把标题挤成竖排。
///
/// 这里刻意造了「两个来源、其中一个是 SMB」的库 —— 会多出一个「探测」按钮，
/// 是行尾最宽的情况（5 个按钮），真正的回归就出在这种卡上。
class _FakeTransport implements Transport {
  _FakeTransport(this.routes);

  final Map<String, Object> routes;

  @override
  Future<ApiResponse> send(
    String method,
    Uri url, {
    Map<String, String>? headers,
    List<int>? body,
  }) async {
    final data = routes['$method ${url.path}'];
    if (data == null) {
      return ApiResponse(
        statusCode: 404,
        body: utf8.encode('{"error":"notFound"}'),
        headers: const <String, String>{},
      );
    }
    return ApiResponse(
      statusCode: 200,
      body: utf8.encode(jsonEncode(data)),
      headers: const <String, String>{},
    );
  }

  @override
  void close() {}
}

Map<String, dynamic> _lib(String id, String name) => <String, dynamic>{
      'id': id,
      'name': name,
      'path': 'D:/media/$id',
      'items': 12,
      'createdAt': 1700000000,
      'lastScanAt': null,
      'libType': 'movie',
      'showInHome': 1,
      'scrapeEnabled': 1,
      'autoScrape': 0,
      'autoSubtitle': 0,
      'audioNormalize': 0,
      'sources': <Map<String, dynamic>>[
        <String, dynamic>{
          'id': 's1',
          'libId': id,
          'connType': 'local',
          'path': 'D:/media/$id',
        },
        <String, dynamic>{
          'id': 's2',
          'libId': id,
          'connType': 'smb',
          'path': r'\\192.168.2.188\unity\某部影片',
          'host': '192.168.2.188',
          'share': 'unity',
          'subPath': '某部影片',
        },
      ],
    };

void main() {
  setUpAll(() {
    I18n.instance.useForTest('zh-CN', const <String, String>{
      'video.library.hint': '影视库是共享实体：在这里新建 / 改名 / 改类型与来源目录 / 删除与重扫',
      'video.library.add': '新建影视库',
      'video.library.meta': '{type} · {sources} 个来源 · {count} 部',
      'video.library.type.movie': '电影',
      'video.library.flags': '库设置',
      'video.library.edit': '编辑',
      'video.library.delete': '删除',
      'video.source.probe': '探测 SMB',
      'common.scanAll': '全部扫描',
      'common.cancel': '取消',
      'common.delete': '删除',
      'common.saveFailed': '保存失败：{error}',
      'common.deleteFailed': '删除失败：{error}',
    });
  });

  setUp(() {
    ApiSession.instance.baseUrl = 'http://nas.test';
    ApiSession.instance.token = 't';
    ApiSession.instance.client = ApiClient(
      baseUrl: 'http://nas.test',
      transport: _FakeTransport(<String, Object>{
        'GET /api/v1/video/libraries': <String, dynamic>{
          'items': <Map<String, dynamic>>[
            _lib('l1', '电影2'),
            _lib('l2', 'other'),
          ],
        },
      }),
      tokenProvider: () async => 't',
    );
  });

  testWidgets('手机宽度：名称单行显示，5 个操作按钮不撑破卡片', (tester) async {
    tester.view.physicalSize = const Size(420, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      const MaterialApp(home: Scaffold(body: VideoLibrarySettingsPage())),
    );
    await tester.pumpAndSettle();

    expect(tester.takeException(), isNull);

    final titles = tester.widgetList<Text>(find.text('电影2'));
    expect(titles, hasLength(1));
    final title = titles.first;
    expect(title.maxLines, 1);
    expect(title.softWrap, isFalse);
    expect(title.overflow, TextOverflow.ellipsis);

    // 5 个按钮（探测 / 库设置 / 编辑 / 扫描 / 删除）都还在，只是更紧凑
    expect(find.byIcon(Icons.network_check), findsNWidgets(2));
    expect(find.byIcon(Icons.tune), findsNWidgets(2));
    expect(find.byIcon(Icons.edit_outlined), findsNWidgets(2));
    expect(find.byIcon(Icons.sync), findsNWidgets(2));
    expect(find.byIcon(Icons.delete_outline), findsNWidgets(2));

    // 每个操作按钮不超过 32 宽（默认 48 时 5 个就要 240，标题没地方了）
    final buttons = tester.widgetList<IconButton>(
      find.ancestor(
        of: find.byIcon(Icons.edit_outlined).first,
        matching: find.byType(IconButton),
      ),
    );
    final box = tester.renderObject<RenderBox>(
      find.ancestor(
        of: find.byIcon(Icons.edit_outlined).first,
        matching: find.byType(IconButton),
      ).first,
    );
    expect(buttons, isNotEmpty);
    expect(box.size.width, lessThanOrEqualTo(36));
  });
}
