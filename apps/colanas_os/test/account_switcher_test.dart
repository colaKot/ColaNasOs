import 'dart:convert';
import 'dart:io';

import 'package:colanas_os/core/app_settings.dart';
import 'package:colanas_os/core/session.dart';
import 'package:colanas_os/core/settings_store.dart';
import 'package:colanas_os/features/accounts/account_switcher_panel.dart';
import 'package:colanas_os/shell/app_shell.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

void main() {
  setUpAll(_loadZh);
  setUp(() async {
    final store = SettingsStore.instance;
    await store.setString('auth.accounts', null);
    await store.setString('auth.server', null);
    await store.setString('auth.username', null);
    await store.setString('auth.password', null);
    await store.setString('auth.token', null);
    await store.setInt('auth.expiresAt', null);
  });

  test('savedAccounts 按最近一次登录倒序：刚刚登录的排第一，上一次的排第二', () {
    final store = SettingsStore.instance;
    store.setString(
      'auth.accounts',
      jsonEncode([
        {
          'server': 'http://192.168.31.20:7788',
          'username': 'cola',
          'lastLoginAt': 100,
          'isAdmin': false,
        },
        {
          'server': 'https://home.gexuan.net:23788',
          'username': 'gexuan',
          'lastLoginAt': 300,
          'isAdmin': true,
        },
        {
          'server': 'https://home.gexuan.net:23788',
          'username': 'home',
          'lastLoginAt': 200,
          'isAdmin': false,
        },
      ]),
    );
    final list = ApiSession.instance.savedAccounts;
    expect(list.map((e) => e.username).toList(), ['gexuan', 'home', 'cola']);
  });

  test('token 过期且没记住密码：切到该账号时进入登录页并预填地址和账号', () async {
    final store = SettingsStore.instance;
    final session = ApiSession.instance;
    session.baseUrl = 'http://127.0.0.1:9';
    session.username = 'current';
    session.token = 'stub';
    session.authState.value = true;
    await store.setString(
      'auth.accounts',
      jsonEncode([
        {
          'server': 'http://192.168.31.20:7788',
          'username': 'cola',
          'lastLoginAt': 500,
          'isAdmin': true,
        },
        {
          'server': 'https://home.gexuan.net:23788',
          'username': 'home',
          'token': 'expired-token',
          'expiresAt': 1,
          'lastLoginAt': 100,
          'isAdmin': false,
        },
      ]),
    );
    final target = session.savedAccounts.firstWhere((a) => a.username == 'home');
    final result = await session.switchAccount(target.key);
    expect(result, AccountSwitchResult.needsLogin);
    expect(session.authState.value, isFalse);
    expect(store.getString('auth.server'), 'https://home.gexuan.net:23788');
    expect(store.getString('auth.username'), 'home');
  });

  test('移除记录只删那一条地址+账号', () async {
    final store = SettingsStore.instance;
    await store.setString(
      'auth.accounts',
      jsonEncode([
        {'server': 'https://a.example', 'username': 'u1', 'lastLoginAt': 200},
        {'server': 'https://a.example', 'username': 'u2', 'lastLoginAt': 100},
      ]),
    );
    await ApiSession.instance.removeSavedAccount('https://a.example|u1');
    final left = ApiSession.instance.savedAccounts;
    expect(left.length, 1);
    expect(left.single.username, 'u2');
  });

  testWidgets('左下角账号面板：列出当前账号、其他账号与登录入口', (tester) async {
    final store = SettingsStore.instance;
    final session = ApiSession.instance;
    session.baseUrl = 'https://home.gexuan.net:23788';
    session.username = 'gexuan';
    session.token = 'stub';
    session.authState.value = true;
    session.isAdminFromServer = true;
    await store.setString(
      'auth.accounts',
      jsonEncode([
        {
          'server': 'https://home.gexuan.net:23788',
          'username': 'gexuan',
          'token': 'stub',
          'lastLoginAt': 300,
          'isAdmin': true,
        },
        {
          'server': 'https://home.gexuan.net:23788',
          'username': 'home',
          'lastLoginAt': 200,
          'isAdmin': false,
        },
        {
          'server': 'http://192.168.31.20:7788',
          'username': 'cola',
          'lastLoginAt': 100,
          'isAdmin': false,
        },
      ]),
    );
    tester.view.physicalSize = const Size(420, 820);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: Align(
            alignment: Alignment.bottomLeft,
            child: SizedBox(width: 322, child: const AccountSwitcherPanel()),
          ),
        ),
      ),
    );
    await tester.pump();

    expect(find.text('gexuan'), findsWidgets);
    expect(find.text('home'), findsOneWidget);
    expect(find.text('cola'), findsOneWidget);
    expect(find.byIcon(Icons.add_rounded), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('左下角账号面板：点账号先弹二次确认，取消不会切换', (tester) async {
    final store = SettingsStore.instance;
    final session = ApiSession.instance;
    session.baseUrl = 'https://home.gexuan.net:23788';
    session.username = 'gexuan';
    session.token = 'stub';
    session.authState.value = true;
    session.isAdminFromServer = true;
    await store.setString('auth.server', 'https://home.gexuan.net:23788');
    await store.setString(
      'auth.accounts',
      jsonEncode([
        {
          'server': 'https://home.gexuan.net:23788',
          'username': 'gexuan',
          'token': 'stub',
          'lastLoginAt': 300,
          'isAdmin': true,
        },
        {
          'server': 'https://home.gexuan.net:23788',
          'username': 'home',
          'lastLoginAt': 200,
          'isAdmin': false,
        },
      ]),
    );
    tester.view.physicalSize = const Size(420, 820);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: Align(
            alignment: Alignment.bottomLeft,
            child: SizedBox(width: 322, child: const AccountSwitcherPanel()),
          ),
        ),
      ),
    );
    await tester.pump();

    await tester.tap(find.text('home'));
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog), findsOneWidget);
    expect(find.text('切换到 home？'), findsOneWidget);
    expect(find.text('确认切换'), findsOneWidget);

    await tester.tap(find.widgetWithText(TextButton, '取消'));
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog), findsNothing);
    expect(session.username, 'gexuan');
    expect(store.getString('auth.username'), isNot('home'));
    expect(tester.takeException(), isNull);
  });

  testWidgets('设置页：账号在服务端上面，最近登录列表按时间倒序', (tester) async {
    final store = SettingsStore.instance;
    final session = ApiSession.instance;
    session.baseUrl = 'https://home.gexuan.net:23788';
    session.username = 'gexuan';
    session.token = 'stub';
    session.authState.value = true;
    session.isAdminFromServer = true;
    AppSettings.instance.layoutId.value = NasLayoutRegistry.defaultId;
    await store.setString(
      'auth.accounts',
      jsonEncode([
        {
          'server': 'http://192.168.31.20:7788',
          'username': 'cola',
          'lastLoginAt': 100,
          'isAdmin': false,
        },
        {
          'server': 'https://home.gexuan.net:23788',
          'username': 'gexuan',
          'token': 'stub',
          'lastLoginAt': 300,
          'isAdmin': true,
        },
        {
          'server': 'https://home.gexuan.net:23788',
          'username': 'home',
          'lastLoginAt': 200,
          'isAdmin': false,
        },
      ]),
    );
    tester.view.physicalSize = const Size(1600, 1000);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    await tester.pumpWidget(const MaterialApp(home: AppShell()));
    await tester.pump();
    if (find.byType(AlertDialog).evaluate().isNotEmpty) {
      await tester.tap(find.byType(FilledButton).first);
      await tester.pump(const Duration(milliseconds: 32));
    }
    final settingsEntry = find.byKey(NasSideNav.keyOf('app', 'settings'));
    await tester.ensureVisible(settingsEntry);
    await tester.tap(settingsEntry);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 32));
    expect(tester.takeException(), isNull);

    final accountNav = find.byKey(NasSideNav.keyOf('settings', 'account'));
    final serverNav = find.byKey(NasSideNav.keyOf('settings', 'server'));
    expect(accountNav, findsOneWidget);
    expect(serverNav, findsOneWidget);
    expect(
      tester.getTopLeft(accountNav).dy < tester.getTopLeft(serverNav).dy,
      isTrue,
      reason: '「账号」必须排在「服务端」上面',
    );
    expect(find.text('最近登录'), findsOneWidget);

    expect(find.text('gexuan'), findsWidgets);
    final yHome = tester.getTopLeft(find.text('home')).dy;
    final yCola = tester.getTopLeft(find.text('cola')).dy;
    expect(yHome < yCola, isTrue, reason: '上一次登录的应排在更早登录的前面');

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
    session.authState.value = false;
    session.token = null;
    session.username = null;
    session.isAdminFromServer = false;
  });
}

void _loadZh() {
  final file = File('../../packages/nas_core/lib/l10n/zh-CN.json');
  final json = jsonDecode(file.readAsStringSync()) as Map<String, dynamic>;
  final messages = (json['messages'] as Map).map(
    (k, v) => MapEntry(k.toString(), '$v'),
  );
  I18n.instance.useForTest('zh-CN', messages);
}