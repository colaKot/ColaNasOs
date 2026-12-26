import 'package:material_ui/material_ui.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/session.dart';
import 'account_format.dart';
import 'account_switch_confirm.dart';

/// 左下角头像的账号切换面板（方向 B：贴着头像向上弹的浮层）。
///
/// 桌面上从底部左侧弹出；窄窗口退化为底部居中的浮层。
/// 浮层不盖灰色蒙版：底下的工作台保持原样，只有面板本身带柔和阴影。
Future<void> showAccountSwitcher(
  BuildContext context, {
  VoidCallback? onManage,
}) async {
  final wide = MediaQuery.sizeOf(context).width >= 520;
  await showGeneralDialog<void>(
    context: context,
    barrierDismissible: true,
    barrierLabel: tr('common.close'),
    // 明确不加蒙版：面板是轻量浮层，不要压暗或盖住下面的工作台
    barrierColor: Colors.transparent,
    transitionDuration: const Duration(milliseconds: 140),
    pageBuilder: (ctx, _, _) {
      final panel = AccountSwitcherPanel(onManage: onManage);
      if (!wide) {
        return SafeArea(
          child: Align(
            alignment: Alignment.bottomCenter,
            child: Padding(
              padding: const EdgeInsets.all(12),
              child: ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 348),
                child: panel,
              ),
            ),
          ),
        );
      }
      return Stack(
        children: [
          Positioned(left: 14, bottom: 76, width: 336, child: panel),
        ],
      );
    },
    transitionBuilder: (ctx, anim, _, child) => FadeTransition(
      opacity: CurvedAnimation(parent: anim, curve: Curves.easeOut),
      child: child,
    ),
  );
}

class AccountSwitcherPanel extends StatefulWidget {
  const AccountSwitcherPanel({super.key, this.onManage});

  final VoidCallback? onManage;

  @override
  State<AccountSwitcherPanel> createState() => _AccountSwitcherPanelState();
}

class _AccountSwitcherPanelState extends State<AccountSwitcherPanel> {
  String? _busyKey;

  SavedAccount? _currentAccount(List<SavedAccount> accounts) {
    final session = ApiSession.instance;
    for (final a in accounts) {
      if (session.isCurrentSavedAccount(a)) return a;
    }
    final user = (session.username ?? '').trim();
    if (user.isEmpty || session.token == null) return null;
    return SavedAccount(
      server: session.baseUrl,
      username: user,
      token: session.token,
      lastLoginAt: DateTime.now().millisecondsSinceEpoch,
      isAdmin: session.isAdmin,
      scopes: session.scopes,
      allowedApps: session.allowedApps,
    );
  }

  Future<void> _switch(SavedAccount account) async {
    if (_busyKey != null) return;
    final ok = await confirmAccountSwitch(context, account);
    if (!ok || !mounted) return;
    final messenger = ScaffoldMessenger.maybeOf(context);
    setState(() => _busyKey = account.key);
    final result = await ApiSession.instance.switchAccount(account.key);
    if (!mounted) return;
    setState(() => _busyKey = null);
    switch (result) {
      case AccountSwitchResult.switched:
        messenger?.showSnackBar(
          SnackBar(
            content: Text(
              tr('settings.accounts.switched', {
                'name': account.username,
                'host': accountHost(account.server),
              }),
            ),
          ),
        );
        Navigator.of(context).maybePop();
      case AccountSwitchResult.needsLogin:
        Navigator.of(context).maybePop();
      case AccountSwitchResult.current:
        Navigator.of(context).maybePop();
      case AccountSwitchResult.notFound:
      case AccountSwitchResult.failed:
        messenger?.showSnackBar(
          SnackBar(content: Text(tr('settings.accounts.switchFailed', {'error': ''}))),
        );
    }
  }

  Future<void> _addAccount() async {
    Navigator.of(context).maybePop();
    await ApiSession.instance.beginAddAccount();
  }

  void _manage() {
    Navigator.of(context).maybePop();
    widget.onManage?.call();
  }

  Future<void> _logout() async {
    Navigator.of(context).maybePop();
    await ApiSession.instance.logout();
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final dark = theme.brightness == Brightness.dark;
    final primary = scheme.primary;
    final muted = scheme.onSurfaceVariant;

    // 不要用 scheme.surfaceContainer：部分皮肤把它映射成一块发灰的面板色，
    // 实际看起来像盖了层灰色蒙版。面板要干净、明亮、不透明。
    final panelColor = dark ? const Color(0xFF171C24) : Colors.white;
    final hairline = dark
        ? Colors.white.withValues(alpha: 0.08)
        : const Color(0xFFE9EDF4);

    final accounts = ApiSession.instance.savedAccounts;
    final current = _currentAccount(accounts);
    final others = accounts
        .where((a) => current == null || a.key != current.key)
        .toList();

    return DecoratedBox(
      decoration: BoxDecoration(
        borderRadius: BorderRadius.circular(18),
        boxShadow: [
          BoxShadow(
            color: Colors.black.withValues(alpha: dark ? 0.45 : 0.14),
            blurRadius: 32,
            spreadRadius: -4,
            offset: const Offset(0, 12),
          ),
          BoxShadow(
            color: Colors.black.withValues(alpha: dark ? 0.30 : 0.05),
            blurRadius: 6,
            offset: const Offset(0, 2),
          ),
        ],
      ),
      child: Material(
        color: panelColor,
        clipBehavior: Clip.antiAlias,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(18),
          side: BorderSide(color: hairline),
        ),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            // 顶栏：标题 + 关闭
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 10, 8, 6),
              child: Row(
                children: [
                  Text(
                    tr('settings.nav.account'),
                    style: TextStyle(
                      fontSize: 12.5,
                      fontWeight: FontWeight.w600,
                      letterSpacing: 0.2,
                      color: muted,
                    ),
                  ),
                  const Spacer(),
                  IconButton(
                    tooltip: tr('common.close'),
                    onPressed: () => Navigator.of(context).maybePop(),
                    icon: const Icon(Icons.close, size: 16),
                    style: IconButton.styleFrom(
                      foregroundColor: muted,
                      hoverColor: dark
                          ? Colors.white.withValues(alpha: 0.06)
                          : const Color(0xFFF2F5FA),
                      padding: EdgeInsets.zero,
                      minimumSize: const Size(28, 28),
                      maximumSize: const Size(28, 28),
                      shape: RoundedRectangleBorder(
                        borderRadius: BorderRadius.circular(8),
                      ),
                    ),
                  ),
                ],
              ),
            ),

            // 当前账号
            if (current != null)
              Padding(
                padding: const EdgeInsets.symmetric(horizontal: 10),
                child: _CurrentAccountTile(account: current, dark: dark),
              ),

            // 其他账号标题
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 12, 16, 4),
              child: Row(
                children: [
                  Text(
                    tr('settings.accounts.others'),
                    style: TextStyle(
                      fontSize: 11.5,
                      fontWeight: FontWeight.w500,
                      color: muted.withValues(alpha: 0.75),
                    ),
                  ),
                  const SizedBox(width: 6),
                  Container(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 5,
                      vertical: 1,
                    ),
                    decoration: BoxDecoration(
                      color: dark
                          ? Colors.white.withValues(alpha: 0.06)
                          : const Color(0xFFF1F4F9),
                      borderRadius: BorderRadius.circular(999),
                    ),
                    child: Text(
                      '${others.length}',
                      style: TextStyle(
                        fontSize: 10,
                        fontWeight: FontWeight.w600,
                        color: muted.withValues(alpha: 0.75),
                      ),
                    ),
                  ),
                ],
              ),
            ),

            // 其他账号列表
            ConstrainedBox(
              constraints: const BoxConstraints(maxHeight: 236),
              child: others.isEmpty
                  ? Padding(
                      padding: const EdgeInsets.fromLTRB(16, 10, 16, 16),
                      child: Align(
                        alignment: Alignment.centerLeft,
                        child: Text(
                          tr('settings.accounts.empty'),
                          style: TextStyle(
                            fontSize: NasTokens.fontCaption,
                            color: muted.withValues(alpha: 0.7),
                          ),
                        ),
                      ),
                    )
                  : ListView(
                      shrinkWrap: true,
                      padding: const EdgeInsets.fromLTRB(6, 2, 6, 6),
                      children: [
                        for (final a in others)
                          _OtherAccountTile(
                            account: a,
                            busy: _busyKey == a.key,
                            dark: dark,
                            onTap: () => _switch(a),
                          ),
                      ],
                    ),
            ),

            Divider(height: 1, thickness: 1, color: hairline),

            // 底部操作
            Padding(
              padding: const EdgeInsets.fromLTRB(10, 10, 10, 6),
              child: Column(
                children: [
                  _AddAccountButton(onTap: _addAccount, dark: dark),
                  const SizedBox(height: 2),
                  Row(
                    children: [
                      TextButton(
                        onPressed: _manage,
                        style: TextButton.styleFrom(
                          foregroundColor: primary,
                          visualDensity: VisualDensity.compact,
                          padding: const EdgeInsets.symmetric(horizontal: 8),
                          minimumSize: const Size(0, 30),
                          tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                          textStyle: const TextStyle(
                            fontSize: 12.5,
                            fontWeight: FontWeight.w500,
                          ),
                        ),
                        child: Row(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            Text(tr('settings.accounts.manage')),
                            const SizedBox(width: 1),
                            const Icon(Icons.chevron_right, size: 15),
                          ],
                        ),
                      ),
                      const Spacer(),
                      TextButton.icon(
                        onPressed: _logout,
                        icon: const Icon(Icons.logout, size: 14),
                        label: Text(tr('nav.logout')),
                        style: TextButton.styleFrom(
                          foregroundColor: scheme.error,
                          visualDensity: VisualDensity.compact,
                          padding: const EdgeInsets.symmetric(horizontal: 8),
                          minimumSize: const Size(0, 30),
                          tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                          textStyle: const TextStyle(
                            fontSize: 12.5,
                            fontWeight: FontWeight.w500,
                          ),
                        ),
                      ),
                    ],
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// 当前账号卡：浅蓝渐变 + 细描边，右边用圆形对勾徽标标出「当前」。
class _CurrentAccountTile extends StatelessWidget {
  const _CurrentAccountTile({required this.account, required this.dark});

  final SavedAccount account;
  final bool dark;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final primary = scheme.primary;
    final initial = account.username.isEmpty
        ? '?'
        : account.username.substring(0, 1).toUpperCase();
    final role = account.isAdmin
        ? tr('settings.account.roleAdmin')
        : tr('settings.account.roleLimited');
    return Container(
      padding: const EdgeInsets.fromLTRB(11, 10, 10, 10),
      decoration: BoxDecoration(
        borderRadius: BorderRadius.circular(13),
        gradient: LinearGradient(
          begin: Alignment.topLeft,
          end: Alignment.bottomRight,
          colors: dark
              ? [
                  primary.withValues(alpha: 0.20),
                  primary.withValues(alpha: 0.08),
                ]
              : [const Color(0xFFF3F7FF), const Color(0xFFEAF2FF)],
        ),
        border: Border.all(
          color: primary.withValues(alpha: dark ? 0.30 : 0.18),
        ),
      ),
      child: Row(
        children: [
          Container(
            width: 34,
            height: 34,
            alignment: Alignment.center,
            decoration: BoxDecoration(
              shape: BoxShape.circle,
              gradient: LinearGradient(
                begin: Alignment.topLeft,
                end: Alignment.bottomRight,
                colors: [primary, Color.lerp(primary, Colors.white, 0.22)!],
              ),
            ),
            child: Text(
              initial,
              style: const TextStyle(
                fontSize: 13.5,
                fontWeight: FontWeight.w700,
                color: Colors.white,
              ),
            ),
          ),
          const SizedBox(width: 10),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(
                  children: [
                    Flexible(
                      child: Text(
                        account.username,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          fontSize: 14,
                          fontWeight: FontWeight.w700,
                          color: scheme.onSurface,
                        ),
                      ),
                    ),
                    const SizedBox(width: 6),
                    Container(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 6,
                        vertical: 1.5,
                      ),
                      decoration: BoxDecoration(
                        color: primary.withValues(alpha: dark ? 0.22 : 0.10),
                        borderRadius: BorderRadius.circular(999),
                      ),
                      child: Text(
                        role,
                        style: TextStyle(
                          fontSize: 10,
                          fontWeight: FontWeight.w600,
                          color: primary,
                        ),
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 2),
                Text(
                  accountHost(account.server),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: 11,
                    color: scheme.onSurfaceVariant,
                  ),
                ),
              ],
            ),
          ),
          const SizedBox(width: 8),
          Container(
            padding: const EdgeInsets.fromLTRB(5, 4, 8, 4),
            decoration: BoxDecoration(
              color: primary.withValues(alpha: dark ? 0.18 : 0.09),
              borderRadius: BorderRadius.circular(999),
            ),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                Container(
                  width: 16,
                  height: 16,
                  decoration: BoxDecoration(
                    color: primary,
                    shape: BoxShape.circle,
                  ),
                  child: const Icon(Icons.check, size: 11, color: Colors.white),
                ),
                const SizedBox(width: 4),
                Text(
                  tr('settings.accounts.current'),
                  style: TextStyle(
                    fontSize: 11,
                    fontWeight: FontWeight.w600,
                    color: primary,
                  ),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}

/// 其他账号行：整行可点，hover 有浅底反馈，右侧是轻量的「切换」胶囊。
class _OtherAccountTile extends StatelessWidget {
  const _OtherAccountTile({
    required this.account,
    required this.busy,
    required this.dark,
    required this.onTap,
  });

  final SavedAccount account;
  final bool busy;
  final bool dark;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final primary = scheme.primary;
    final initial = account.username.isEmpty
        ? '?'
        : account.username.substring(0, 1).toUpperCase();
    final role = account.isAdmin
        ? tr('settings.account.roleAdmin')
        : tr('settings.account.roleLimited');
    final host = accountHost(account.server);
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 1),
      child: InkWell(
        onTap: busy ? null : onTap,
        borderRadius: BorderRadius.circular(11),
        hoverColor: dark
            ? Colors.white.withValues(alpha: 0.05)
            : const Color(0xFFF5F8FD),
        splashColor: primary.withValues(alpha: 0.07),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 8),
          child: Row(
            children: [
              Container(
                width: 28,
                height: 28,
                alignment: Alignment.center,
                decoration: BoxDecoration(
                  shape: BoxShape.circle,
                  color: primary.withValues(alpha: dark ? 0.20 : 0.10),
                ),
                child: Text(
                  initial,
                  style: TextStyle(
                    fontSize: 11.5,
                    fontWeight: FontWeight.w700,
                    color: primary,
                  ),
                ),
              ),
              const SizedBox(width: 10),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      account.username,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: 13.5,
                        fontWeight: FontWeight.w600,
                        color: scheme.onSurface,
                      ),
                    ),
                    const SizedBox(height: 1.5),
                    Text(
                      account.needsRelogin
                          ? '$host · ${tr('settings.accounts.relogin')}'
                          : '$host · $role',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: 11,
                        color: account.needsRelogin
                            ? scheme.error.withValues(alpha: 0.85)
                            : scheme.onSurfaceVariant.withValues(alpha: 0.85),
                      ),
                    ),
                  ],
                ),
              ),
              const SizedBox(width: 8),
              if (busy)
                SizedBox(
                  width: 16,
                  height: 16,
                  child: CircularProgressIndicator(
                    strokeWidth: 2,
                    color: primary,
                  ),
                )
              else
                Container(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 10,
                    vertical: 5,
                  ),
                  decoration: BoxDecoration(
                    color: primary.withValues(alpha: dark ? 0.16 : 0.07),
                    borderRadius: BorderRadius.circular(8),
                  ),
                  child: Text(
                    tr('settings.accounts.switchAction'),
                    style: TextStyle(
                      fontSize: 11.5,
                      fontWeight: FontWeight.w600,
                      color: primary,
                    ),
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }
}

/// 「登录其他账号」：浅色填充的整行按钮，比大号描边按钮更轻。
class _AddAccountButton extends StatelessWidget {
  const _AddAccountButton({required this.onTap, required this.dark});

  final VoidCallback onTap;
  final bool dark;

  @override
  Widget build(BuildContext context) {
    final primary = Theme.of(context).colorScheme.primary;
    final radius = BorderRadius.circular(10);
    return SizedBox(
      width: double.infinity,
      height: 38,
      child: Material(
        color: primary.withValues(alpha: dark ? 0.12 : 0.06),
        clipBehavior: Clip.antiAlias,
        shape: RoundedRectangleBorder(
          borderRadius: radius,
          side: BorderSide(color: primary.withValues(alpha: 0.14)),
        ),
        child: InkWell(
          onTap: onTap,
          hoverColor: primary.withValues(alpha: 0.05),
          child: Row(
            mainAxisAlignment: MainAxisAlignment.center,
            children: [
              Icon(Icons.add_rounded, size: 17, color: primary),
              const SizedBox(width: 5),
              Text(
                tr('settings.accounts.add'),
                style: TextStyle(
                  fontSize: 12.5,
                  fontWeight: FontWeight.w600,
                  color: primary,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}