import '../../core/session.dart';

/// 演员头像的地址与鉴权头。
///
/// 服务端现在把头像**落到本地**（`<dataDir>/actor-avatars/`），接口回的是本机
/// 相对地址 `/api/v1/video/actor/avatar?key=…`：客户端只跟自己的 NAS 通信，
/// 不再为一张 64×64 的小图去公网等 2~4 秒（内网 NAS 上这就是「头像都没有」）。
///
/// 老数据 / 老服务端还可能给第三方绝对地址（jdbstatic、javbus、TMDB），
/// 这里一并兼容：绝对地址原样用，但**不带 Authorization** —— 那不是本服务的
/// 接口，带 token 既没用又会让浏览器多一次 CORS 预检。
String? actorAvatarSrc(String? raw) {
  final s = (raw ?? '').trim();
  if (s.isEmpty) return null;
  if (s.startsWith('http://') || s.startsWith('https://')) return s;
  if (s.startsWith('/')) return '${ApiSession.instance.baseUrl}$s';
  return s;
}

/// 是否是本服务的头像接口（需要也只需要在这时才带上登录态）
bool actorAvatarIsLocal(String? raw) {
  final s = (raw ?? '').trim();
  return s.startsWith('/') || s.contains('/api/v1/video/actor/avatar');
}

/// 本服务接口的鉴权头；第三方地址返回空表
Map<String, String> actorAvatarHeaders(String? raw) {
  if (!actorAvatarIsLocal(raw)) return const {};
  final token = ApiSession.instance.token;
  return token == null ? const {} : {'authorization': 'Bearer $token'};
}
