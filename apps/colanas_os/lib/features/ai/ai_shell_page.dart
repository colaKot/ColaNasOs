import 'package:material_ui/material_ui.dart';

import '../../shell/app_nav_shell.dart';
import '../settings/ai_access_page.dart';
import 'ai_memory_page.dart';

/// AI 一级菜单：AI 记忆（默认） / AI 接入（原「设置 → AI 接入」）。
class AiShellPage extends StatelessWidget {
  const AiShellPage({super.key});

  @override
  Widget build(BuildContext context) {
    return AppNavShell(
      appId: 'ai',
      defaultKey: 'memory',
      content: (key) => _content(key),
    );
  }

  /// 二级菜单分发（`tool/check/app-nav-check.js` 按这个方法名做对账）
  Widget _content(String key) {
    switch (key) {
      case 'access':
        return const AiAccessPage(embedded: true);
      // nav-default: memory
      default:
        return const AiMemoryPage();
    }
  }
}