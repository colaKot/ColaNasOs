import 'package:material_ui/material_ui.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/session.dart';
import 'account_format.dart';

/// 切换账号前的二次确认。
///
/// 切换会退出当前会话并重建整棵界面树（同时清掉各模块的进程内缓存），
/// 未保存中的操作会中断，所以设置页和左下角账号面板都先走这一个确认框。
Future<bool> confirmAccountSwitch(
  BuildContext context,
  SavedAccount account,
) async {
  final ok = await showDialog<bool>(
    context: context,
    builder: (ctx) {
      final scheme = Theme.of(ctx).colorScheme;
      return AlertDialog(
        title: Text(
          tr('settings.accounts.switchConfirmTitle', {'name': account.username}),
        ),
        content: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 420),
          child: Text(
            tr('settings.accounts.switchConfirmBody', {
              'name': account.username,
              'host': accountHost(account.server),
            }),
            style: TextStyle(
              fontSize: NasTokens.fontCaption,
              height: 1.55,
              color: scheme.onSurfaceVariant,
            ),
          ),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx, false),
            child: Text(tr('common.cancel')),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, true),
            child: Text(tr('settings.accounts.switchConfirmAction')),
          ),
        ],
      );
    },
  );
  return ok == true;
}