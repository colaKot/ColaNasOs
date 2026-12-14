/// 音乐兼容接口的地址映射点：客户端 `/api/music/*` → `/api/v1/music/compat/*`。
///
/// 字段映射、cursor → page 换算、int id ↔ uuid 互转全部在服务端
/// `src/modules/music/routes/compat.ts` 完成；客户端只处理两处本地差异：
/// 1. `/api/music/detail/get` 对应服务端 `/compat/detail`；
/// 2. `source/update/$id`、`source/relocate/$id` 的 id 改为收在 body 里。
///
/// 所有差异集中在这一层，业务 service / view 不再感知地址差异。
library;

import 'dart:convert';

import 'package:http/http.dart' as http;

import '../../../../core/perf_diagnostics.dart';
import 'cola_api_controller.dart';

class CompatApi {
  const CompatApi._();

  /// 全局单例：`http.post` / `http.get` 每次调用都会新建 Client，等于每个接口
  /// 都重做一次 DNS + TCP + TLS。手机连公网域名时单次握手就要几百毫秒，
  /// 一个歌单详情页（列表 + 若干封面）叠起来就是"点进去要等很久"。
  /// 换成同一个 Client 后连接被复用，并且能把耗时交给统一诊断层。
  static final http.Client _client = http.Client();

  static const Duration _timeout = Duration(seconds: 30);

  /// 前缀：`apiBaseUrl` 是 `/api`，这里补成内核的真实前缀
  static const String _compatPrefix = '/api/v1/music/compat';

  /// 路径里拼了 id 的三个端点（正则里只抓数字）
  static final RegExp _sourceIdPath = RegExp(
    r'^/api/music/source/(update|relocate)/(\d+)$',
  );

  static Future<dynamic> send(
    String method,
    String path, {
    Map<String, dynamic>? body,
    Map<String, String>? query,
  }) async {
    final target = _targetOf(path, body: body, query: query);
    final base = ApiController.instance.baseUrl.trim();
    if (base.isEmpty) {
      throw StateError('尚未配置服务器地址');
    }
    final uri = Uri.parse('$base${target.path}')
        .replace(queryParameters: target.query.isEmpty ? null : target.query);

    final headers = <String, String>{
      'accept': 'application/json',
      if (target.body != null)
        'content-type': 'application/json; charset=utf-8',
      ..._authHeaders(),
    };

    final http.Response resp;
    final clock = Stopwatch()..start();
    try {
      if (method.toUpperCase() == 'GET') {
        resp = await _client.get(uri, headers: headers).timeout(_timeout);
      } else {
        resp = await _client
            .post(
              uri,
              headers: headers,
              body: target.body == null ? null : jsonEncode(target.body),
            )
            .timeout(_timeout);
      }
    } catch (_) {
      clock.stop();
      // 以前音乐模块绕过了统一传输层，慢请求/失败一条都量不到；现在统一记账
      PerfDiagnostics.instance.recordRequest(
        method: method.toUpperCase(),
        path: target.path,
        status: 599,
        ms: clock.elapsedMilliseconds,
        bytes: 0,
      );
      rethrow;
    }
    clock.stop();
    if (clock.elapsedMilliseconds >= 1000 || resp.bodyBytes.length >= 2 * 1024 * 1024) {
      PerfDiagnostics.instance.recordRequest(
        method: method.toUpperCase(),
        path: target.path,
        status: resp.statusCode,
        ms: clock.elapsedMilliseconds,
        bytes: resp.bodyBytes.length,
      );
    }

    final text = resp.bodyBytes.isEmpty ? '' : utf8.decode(resp.bodyBytes);
    dynamic decoded;
    if (text.isNotEmpty) {
      try {
        decoded = jsonDecode(text);
      } catch (_) {
        decoded = null;
      }
    }
    if (resp.statusCode >= 400) {
      final msg = decoded is Map && decoded['message'] != null
          ? '${decoded['message']}'
          : 'HTTP ${resp.statusCode}';
      throw StateError(msg);
    }
    // 空响应（204 / 极少数只回状态码的口）给一个空对象，调用方统一按 Map 处理
    return decoded ?? <String, dynamic>{};
  }

  static Map<String, String> _authHeaders() {
    final token = ApiController.instance.accessToken?.trim() ?? '';
    return token.isEmpty
        ? const <String, String>{}
        : {'authorization': 'Bearer $token'};
  }

  /// 参考路径 → 服务端真实路径 + 真实 query + 真实 body
  static ({String path, Map<String, String> query, Map<String, dynamic>? body})
  _targetOf(
    String path, {
    Map<String, dynamic>? body,
    Map<String, String>? query,
  }) {
    final q = <String, String>{...(query ?? const <String, String>{})};
    var payload = body == null ? null : Map<String, dynamic>.from(body);

    // 路径参数 → body.id
    final m = _sourceIdPath.firstMatch(path);
    if (m != null) {
      payload ??= <String, dynamic>{};
      payload['id'] = int.parse(m.group(2)!);
      return (
        path: '$_compatPrefix/source/${m.group(1)}',
        query: q,
        body: payload,
      );
    }

    // 只是名字不同
    if (path == '/api/music/detail/get') {
      return (path: '$_compatPrefix/detail', query: q, body: payload);
    }

    final rest = path.startsWith('/api/music/')
        ? path.substring('/api/music/'.length)
        : path;
    return (path: '$_compatPrefix/$rest', query: q, body: payload);
  }
}
