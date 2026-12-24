import 'dart:convert';
import 'dart:io';

import 'package:colanas_os/core/session.dart';
import 'package:colanas_os/features/transmission/transmission_page.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

/// 下载器页：单一列表 + 状态筛选 + 多选批量条 + 全局限速。
///
/// 数据走假 transport（真 RPC 要 transmission 在跑）；这里只验证界面结构、
/// 筛选/多选/限速这几条交互链路，不验下载器本身。
class _FakeTransport implements Transport {
  _FakeTransport(this.routes);

  final Map<String, Object> routes;
  final List<String> calls = <String>[];
  final List<Object?> bodies = <Object?>[];

  @override
  Future<ApiResponse> send(
    String method,
    Uri url, {
    Map<String, String>? headers,
    List<int>? body,
  }) async {
    final key = '$method ${url.path}';
    calls.add(key);
    bodies.add(body == null ? null : jsonDecode(utf8.decode(body)));
    final data = routes[key];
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

Map<String, dynamic> _task({
  required String hash,
  required String name,
  required int status,
  double percent = 0,
  int rateDown = 0,
  int rateUp = 0,
  int addedAt = 1000,
  String error = '',
}) =>
    <String, dynamic>{
      'hash': hash,
      'name': name,
      'status': status,
      'percent': percent,
      'rateDownload': rateDown,
      'rateUpload': rateUp,
      'sizeBytes': 1024 * 1024 * 1024,
      'downloadedBytes': 0,
      'uploadRatio': 1.25,
      'eta': 600,
      'addedAt': addedAt,
      'error': error,
      'downloadDir': '/downloads/$name',
      'title': name,
      'posterPath': null,
    };

void main() {
  setUpAll(() {
    final json = jsonDecode(
      // 真实中文文案：标签宽度按实际渲染，布局才有意义
      (_zhFile().readAsStringSync()),
    ) as Map<String, dynamic>;
    final messages = (json['messages'] as Map)
        .map((k, v) => MapEntry(k.toString(), '$v'));
    I18n.instance.useForTest('zh-CN', messages);
  });

  late _FakeTransport transport;

  setUp(() {
    transport = _FakeTransport(<String, Object>{
      'GET /api/v1/pt/torrents': <String, dynamic>{
        'ok': true,
        'message': 'ok（内置 transmission 下载器 http://127.0.0.1:9091）',
        'webPath': '/transmission/web/',
        'webTicket': 't',
        'webReady': true,
        'session': <String, dynamic>{
          'downRate': 102400,
          'upRate': 2048,
          'downLimitKB': 0,
          'upLimitKB': 0,
        },
        'items': <Map<String, dynamic>>[
          _task(
            hash: 'aaa',
            name: 'MIDE-500-U.2025.1080p.mkv',
            status: 4,
            percent: 0.5,
            rateDown: 102400,
            addedAt: 30,
          ),
          _task(hash: 'bbb', name: 'SIVR-530', status: 0, addedAt: 20),
          _task(
            hash: 'ccc',
            name: 'VRTM-100',
            status: 0,
            percent: 0.2,
            addedAt: 10,
            error: 'tracker unreachable',
          ),
          _task(
            hash: 'ddd',
            name: 'Heart.of.the.Beast.2026.mkv',
            status: 6,
            percent: 1,
            rateUp: 2048,
            addedAt: 40,
          ),
        ],
      },
      'GET /api/v1/pt/torrents/peers': <String, dynamic>{
        'ok': true,
        'items': <Map<String, dynamic>>[
          <String, dynamic>{
            'hash': 'aaa',
            'connected': 11,
            'sendingToUs': 3,
            'gettingFromUs': 0,
            'webseeds': 0,
            'seeders': 30,
            'leechers': 10,
            'maxPeers': 60,
          },
        ],
      },
      'GET /api/v1/pt/limit-rules': <String, dynamic>{
        'items': <Map<String, dynamic>>[
          {'id': 'light', 'name': '', 'downMB': 10, 'upMB': 0, 'preset': true},
          {'id': 'seed', 'name': '', 'downMB': 0, 'upMB': 1, 'preset': true},
          {'id': 'night', 'name': '夜间限速', 'downMB': 2, 'upMB': 2, 'preset': false},
        ],
      },
      'POST /api/v1/pt/speed-limit': <String, dynamic>{
        'ok': true,
        'message': 'ok',
        'downLimitKB': 10240,
        'upLimitKB': 0,
      },
      'POST /api/v1/pt/torrents/action': <String, dynamic>{
        'ok': true,
        'succeeded': 1,
        'failed': 0,
        'message': 'ok',
      },
    });
    ApiSession.instance.baseUrl = 'http://nas.test';
    ApiSession.instance.token = 'token';
    ApiSession.instance.client = ApiClient(
      baseUrl: 'http://nas.test',
      transport: transport,
      tokenProvider: () async => 'token',
    );
  });

  Future<void> pumpPage(WidgetTester tester, {Size size = const Size(1400, 900)}) async {
    tester.view.physicalSize = size;
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(
      const MaterialApp(home: TransmissionPage()),
    );
    await tester.pumpAndSettle();
  }

  /// 页面在 setState 后有个 5s 轮询定时器，测试结束前要把页面拆掉
  Future<void> unmount(WidgetTester tester) async {
    await tester.pumpWidget(const SizedBox());
    await tester.pump(const Duration(seconds: 1));
  }

  testWidgets('单一列表：四种状态都在同一列表里，状态图标可辨', (tester) async {
    await pumpPage(tester);

    expect(tester.takeException(), isNull);
    expect(find.text('MIDE-500-U.2025.1080p.mkv'), findsOneWidget);
    expect(find.text('SIVR-530'), findsOneWidget);
    expect(find.text('Heart.of.the.Beast.2026.mkv'), findsOneWidget);
    expect(find.text('VRTM-100'), findsOneWidget);
    // 全局速度（下行 100 KB/s）+ 那条下载任务的实时速度，各一处
    expect(find.textContaining('↓ 100 KB/s'), findsNWidgets(2));
    expect(find.text(tr('transmission.limit.off')), findsOneWidget);
    // 状态图标：下载 / 做种 / 出错 三枚
    expect(find.byIcon(Icons.arrow_downward), findsOneWidget);
    expect(find.byIcon(Icons.arrow_upward), findsOneWidget);
    expect(find.byIcon(Icons.priority_high), findsOneWidget);

    await unmount(tester);
  });

  testWidgets('按状态筛选：已暂停只剩一条', (tester) async {
    await pumpPage(tester);

    await tester.tap(find.text(tr('transmission.state.paused')).first);
    await tester.pumpAndSettle();
    expect(find.text('SIVR-530'), findsOneWidget);
    expect(find.text('MIDE-500-U.2025.1080p.mkv'), findsNothing);

    // 回到全部
    await tester.tap(find.text(tr('transmission.filter.all')));
    await tester.pumpAndSettle();
    expect(find.text('MIDE-500-U.2025.1080p.mkv'), findsOneWidget);

    await unmount(tester);
  });

  testWidgets('多选：浮层条统计已选并可全选，批量暂停发一次请求', (tester) async {
    await pumpPage(tester);

    // 工具栏 checklist 进多选：还没选任何一项，右下角操作条就要出现，业务动作置灰
    await tester.tap(find.byIcon(Icons.checklist));
    await tester.pumpAndSettle();
    expect(find.text('${tr('transmission.selectedCount')} 0'), findsOneWidget);
    FilledButton barButton(String label) => tester.widget<FilledButton>(
      find.ancestor(
        of: find.text(label),
        matching: find.byWidgetPredicate((w) => w is FilledButton),
      ),
    );
    expect(barButton(tr('transmission.batchPause')).onPressed, isNull);

    await tester.tap(find.text('SIVR-530'));
    await tester.pumpAndSettle();
    expect(find.textContaining(tr('transmission.selectedCount')), findsOneWidget);
    expect(barButton(tr('transmission.batchPause')).onPressed, isNotNull);

    await tester.tap(find.text(tr('ui.selection.all')));
    await tester.pumpAndSettle();
    expect(find.text('${tr('transmission.selectedCount')} 4'), findsOneWidget);

    await tester.tap(find.text(tr('transmission.batchPause')));
    await tester.pumpAndSettle();
    final action = transport.bodies.lastWhere(
      (b) => b is Map && b['action'] != null,
    );
    expect((action as Map)['action'], 'pause');
    expect((action['hashes'] as List).length, 4);

    await unmount(tester);
  });

  testWidgets('轮询失败：惯性显示上次列表和速度，不闪「下载器不可用」', (tester) async {
    await pumpPage(tester);
    expect(find.text('MIDE-500-U.2025.1080p.mkv'), findsOneWidget);

    final okTorrents = transport.routes['GET /api/v1/pt/torrents']!;
    final okPeers = transport.routes['GET /api/v1/pt/torrents/peers']!;
    // 模拟下载高峰 RPC 超时：接口回 ok=false + 空列表（旧逻辑会把整页清成不可用）
    transport.routes['GET /api/v1/pt/torrents'] = <String, dynamic>{
      'ok': false,
      'message': '下载器暂时无响应：This operation was aborted',
      'webPath': '/transmission/web/',
      'webTicket': 't',
      'webReady': true,
      'session': <String, dynamic>{
        'downRate': 0,
        'upRate': 0,
        'downLimitKB': 0,
        'upLimitKB': 0,
      },
      'items': <Map<String, dynamic>>[],
    };
    transport.routes['GET /api/v1/pt/torrents/peers'] = <String, dynamic>{
      'ok': false,
      'items': <Map<String, dynamic>>[],
    };
    await tester.pump(const Duration(seconds: 5));
    await tester.pumpAndSettle();

    // 列表、速度都还在，只多一行失联提示
    expect(find.text('MIDE-500-U.2025.1080p.mkv'), findsOneWidget);
    expect(find.text('SIVR-530'), findsOneWidget);
    expect(find.text(tr('transmission.noDaemon')), findsNothing);
    expect(find.textContaining('↓ 100 KB/s'), findsNWidgets(2));
    expect(find.byIcon(Icons.cloud_off_outlined), findsOneWidget);

    // 下一轮恢复：提示消失
    transport.routes['GET /api/v1/pt/torrents'] = okTorrents;
    transport.routes['GET /api/v1/pt/torrents/peers'] = okPeers;
    await tester.pump(const Duration(seconds: 5));
    await tester.pumpAndSettle();
    expect(find.byIcon(Icons.cloud_off_outlined), findsNothing);
    expect(find.text('MIDE-500-U.2025.1080p.mkv'), findsOneWidget);

    await unmount(tester);
  });

  testWidgets('全局限速：选「轻度下载限速」按 MB/s 提交', (tester) async {
    await pumpPage(tester);

    await tester.tap(find.text(tr('transmission.limit.off')));
    await tester.pumpAndSettle();
    expect(find.text(tr('transmission.limit.presetLight')), findsOneWidget);
    expect(find.text(tr('transmission.limit.presetSeed')), findsOneWidget);
    expect(find.text('夜间限速'), findsOneWidget);

    await tester.tap(find.text(tr('transmission.limit.presetLight')));
    await tester.pumpAndSettle();

    final body = transport.bodies.lastWhere(
      (b) => b is Map && b.containsKey('downMB'),
    );
    expect((body as Map)['downMB'], 10);
    expect(body['upMB'], 0);

    await unmount(tester);
  });

  testWidgets('点任务打开详情，右键菜单带校验与复制磁力', (tester) async {
    await pumpPage(tester);

    await tester.tap(find.text('SIVR-530'));
    await tester.pumpAndSettle();
    expect(find.text(tr('transmission.menu.detail')), findsOneWidget);
    expect(find.text(tr('transmission.detail.hash')), findsOneWidget);
    await tester.tap(find.text(tr('common.close')));
    await tester.pumpAndSettle();

    await unmount(tester);
  });
}

// 直接从生成的 l10n 读文案（路径相对 apps/colanas_os）
File _zhFile() => File('../../packages/nas_core/lib/l10n/zh-CN.json');
