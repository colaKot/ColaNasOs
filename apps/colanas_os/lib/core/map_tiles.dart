import 'package:flutter/widgets.dart';
import 'package:flutter_map/flutter_map.dart';

import 'session.dart';

/// 底图瓦片统一走内核代理（服务端 30 天本地缓存）。
///
/// 客户端不再直连 Esri / OSM：内网 NAS 到外部底图经常超时，且每次打开地图都会
/// 重复下载；代理后由服务端统一拉取、落盘、过期回退。
///
/// [withToken] 把令牌也拼进 URL：`Image` 这类只能给地址、给不了请求头的加载环节
/// （Flutter Web 上的 `<img>`、外部播放器同款限制）只有 `?token=` 一条路。
/// 内核侧 `/photo/map/tile` 已在 `QUERY_TOKEN_PATHS` 里放行 query token —— 与
/// 视频缩略图 / 博客封面是同一先例。
String tileProxyTemplate({String? serverId, bool withToken = false}) {
  final base = ApiSession.instance.baseUrl;
  final server =
      serverId == null || serverId.isEmpty
          ? ''
          : '&server=${Uri.encodeComponent(serverId)}';
  final token = withToken ? (ApiSession.instance.token ?? '') : '';
  final auth = token.isEmpty ? '' : '&token=${Uri.encodeComponent(token)}';
  return '$base/api/v1/photo/map/tile?z={z}&x={x}&y={y}$server$auth';
}

/// 给 `flutter_map` 的 `TileLayer` 用的请求头（保留：能带头的地方照旧带头）
Map<String, String> tileProxyHeaders() {
  final token = ApiSession.instance.token;
  return {if (token != null) 'authorization': 'Bearer $token'};
}

/// 用 `NetworkImage` 取瓦片，而不是 `NetworkTileProvider`（`package:http`）。
///
/// 为什么自己写一个：`NetworkTileProvider` 在 Web 上走 `http` 的 BrowserClient，
/// 失败时还会被 `silenceExceptions` 吞成透明图 —— 结果就是「地图一片灰、连错误
/// 都看不到」。`Image.network(headers:)` 这条通道在相册缩略图上已经验证可用
/// （同样要 Bearer 鉴权、同样带 header），换成它以后底图的取图链路和缩略图完全一致。
///
/// 另外把 `ImageProvider` 按 URL 缓存：`TileLayer` 每帧都会问一次「这张图的
/// provider 是谁」，每次都 new 一个会让 Flutter 的图片缓存命中不了。
class ProxyTileProvider extends TileProvider {
  ProxyTileProvider({super.headers});

  final Map<String, ImageProvider> _byUrl = {};

  /// 一共被要过多少张瓦片（诊断用：`requested > 0` 但画面还是灰，
  /// 说明请求发出去了、卡在取图/绘制，而不是图层没铺开）
  int requested = 0;

  @override
  ImageProvider getImage(TileCoordinates coordinates, TileLayer options) {
    final url = getTileUrl(coordinates, options);
    requested += 1;
    return _byUrl.putIfAbsent(url, () => NetworkImage(url, headers: headers));
  }

  @override
  void dispose() {
    _byUrl.clear();
    super.dispose();
  }
}
