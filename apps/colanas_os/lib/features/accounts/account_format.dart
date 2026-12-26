import '../../core/i18n_setup.dart';
import '../../core/session.dart';

/// 地址去掉协议与末尾斜杠，展示成 `home.gexuan.net:23788`。
String accountHost(String server) {
  final uri = Uri.tryParse(server.trim());
  if (uri != null && uri.host.isNotEmpty) {
    return uri.hasPort ? '${uri.host}:${uri.port}' : uri.host;
  }
  return server.trim().replaceFirst(RegExp(r'^https?://'), '');
}

/// 「刚刚 / N 分钟前 / N 小时前 / N 天前 / MM-DD」。
String formatAccountLastLogin(int lastLoginAt) {
  if (lastLoginAt <= 0) return '';
  final diff = DateTime.now().millisecondsSinceEpoch - lastLoginAt;
  if (diff < const Duration(minutes: 1).inMilliseconds) {
    return tr('settings.accounts.justNow');
  }
  if (diff < const Duration(hours: 1).inMilliseconds) {
    final n = (diff / const Duration(minutes: 1).inMilliseconds).floor();
    return tr('settings.accounts.minutesAgo', {'n': '$n'});
  }
  if (diff < const Duration(days: 1).inMilliseconds) {
    final n = (diff / const Duration(hours: 1).inMilliseconds).floor();
    return tr('settings.accounts.hoursAgo', {'n': '$n'});
  }
  if (diff < const Duration(days: 7).inMilliseconds) {
    final n = (diff / const Duration(days: 1).inMilliseconds).floor();
    return tr('settings.accounts.daysAgo', {'n': '$n'});
  }
  final d = DateTime.fromMillisecondsSinceEpoch(lastLoginAt);
  final mm = d.month.toString().padLeft(2, '0');
  final dd = d.day.toString().padLeft(2, '0');
  return '$mm-$dd';
}

/// 列表行副标题：「超级管理员 · home.gexuan.net:23788 · 刚刚」。
String accountSubtitle(SavedAccount a, {bool isCurrent = false}) {
  final role = a.isAdmin
      ? tr('settings.account.roleAdmin')
      : tr('settings.account.roleLimited');
  final host = accountHost(a.server);
  if (isCurrent) {
    return '$role · $host · ${tr('settings.accounts.justNow')}';
  }
  final last = formatAccountLastLogin(a.lastLoginAt);
  return '$role · $host${last.isEmpty ? '' : ' · $last'}';
}