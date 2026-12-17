import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:nas_core/nas_core.dart';

import 'package:colanas_os/features/settings/ai_access_page.dart';

/// 设置 → AI 接入页：有「一键接入」区块、命令行默认展示本机 CLI、可切到源码与测试。
void main() {
  setUpAll(() {
    I18n.instance.useForTest('zh-CN', const {
      'settings.aiAccess.title': 'AI 接入',
      'settings.aiAccess.subtitle': '一键把 colanas 接入本机 AI 工具',
      'settings.aiAccess.oneClickTitle': '一键接入',
      'settings.aiAccess.oneClickHint': '生成只读令牌并安装技能',
      'settings.aiAccess.oneClickButton': '一键接入',
      'settings.aiAccess.installing': '正在接入…',
      'settings.aiAccess.refresh': '刷新状态',
      'settings.aiAccess.done': '接入完成',
      'settings.aiAccess.noTools': '未检测到 AI 工具',
      'settings.aiAccess.toolsTitle': '检测到的 AI 工具',
      'settings.aiAccess.launcher': '命令行入口',
      'settings.aiAccess.inPath': '已在 PATH',
      'settings.aiAccess.notInPath': '尚未加入 PATH',
      'settings.aiAccess.launcherMissing': '未生成',
      'settings.aiAccess.token': '只读令牌',
      'settings.aiAccess.tokenOk': '已配置',
      'settings.aiAccess.tokenNone': '未配置',
      'settings.aiAccess.config': 'CLI 连接',
      'settings.aiAccess.configOk': '已连接',
      'settings.aiAccess.configNone': '未连接',
      'settings.aiAccess.stateInstalled': '已接入',
      'settings.aiAccess.stateMissing': '未安装',
      'settings.aiAccess.stateOutdated': '版本过期',
      'settings.aiAccess.stateToolMissing': '未检测到',
      'settings.aiAccess.tabContent': '本机 CLI',
      'settings.aiAccess.tabDev': '源码与测试',
      'settings.aiAccess.contentHint': '在服务端电脑的终端里直接运行：',
      'settings.aiAccess.devHint': '在源码仓库里查工程信息',
      'settings.aiAccess.copy': '复制命令',
      'settings.aiAccess.copied': '已复制',
      'settings.aiAccess.genToken': '生成只读令牌',
      'settings.aiAccess.genTokenHint': '生成只读令牌并填入连接命令',
      'settings.aiAccess.toolsTitleCli': '可用命令',
      'settings.aiAccess.note': '在运行服务端的这台电脑上生效',
      'settings.aiAccess.adminOnly': '仅管理员可一键接入',
    });
  });

  String commandsOf(WidgetTester tester) =>
      tester.widget<SelectableText>(find.byType(SelectableText)).data ?? '';

  testWidgets('有一键接入区块，默认本机 CLI，可切到源码与测试', (tester) async {
    tester.view.devicePixelRatio = 1.0;
    tester.view.physicalSize = const Size(1400, 3000);
    addTearDown(tester.view.reset);
    await tester.pumpWidget(const MaterialApp(home: AiAccessPage()));
    await tester.pumpAndSettle();

    expect(find.text('一键接入'), findsWidgets);
    expect(find.text('刷新状态'), findsOneWidget);
    expect(find.text('本机 CLI'), findsOneWidget);
    expect(find.text('源码与测试'), findsOneWidget);

    final content = commandsOf(tester);
    expect(content.contains('colanas connect --url'), isTrue);
    expect(content.contains('colanas photo search'), isTrue);
    expect(content.contains('mcpServers'), isFalse);

    await tester.tap(find.text('源码与测试'));
    await tester.pumpAndSettle();
    final dev = commandsOf(tester);
    expect(dev.contains('colanas dev facts'), isTrue);
    expect(dev.contains('colanas test kernel-boot'), isTrue);
  });
}