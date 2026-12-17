import 'dart:async';
import 'dart:convert';

import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/session.dart';

/// 下载 App 的「设置」页：上传端口 + 自动端口映射（UPnP / NAT-PMP）。
///
/// 两项都存服务端（`pt.connection`），改完由内核直接 session-set 到内置下载器，
/// 端口立刻重绑，不需要重启；外网能不能连进来仍取决于路由器有没有把这个端口
/// 转发到本机 —— 所以页面把「端口是否开放」也标出来，而不是让用户自己猜。
class TransmissionSettingsPage extends StatefulWidget {
  const TransmissionSettingsPage({super.key});

  @override
  State<TransmissionSettingsPage> createState() => _TransmissionSettingsPageState();
}

class _TransmissionSettingsPageState extends State<TransmissionSettingsPage> {
  final _port = TextEditingController();
  bool _loading = true;
  bool _saving = false;
  String _error = '';

  /// 保存下来的设置
  int _savedPort = 0;
  bool _upnp = false;

  /// 下载器眼下的真实端口 + 端口连通性（后台探测，拿不到就是未知）
  int _activePort = 0;
  bool _portKnown = false;
  bool _portOpen = false;

  @override
  void initState() {
    super.initState();
    unawaited(_load());
  }

  @override
  void dispose() {
    _port.dispose();
    super.dispose();
  }

  Future<Map<String, dynamic>?> _call(String method, {Object? body}) async {
    final client = ApiSession.instance.client;
    final token = ApiSession.instance.token;
    final res = await client.transport.send(
      method,
      Uri.parse('${client.baseUrl}/api/v1/pt/connection'),
      headers: <String, String>{
        'content-type': 'application/json',
        if (token != null && token.isNotEmpty) 'authorization': 'Bearer $token',
      },
      body: body == null ? null : utf8.encode(jsonEncode(body)),
    );
    final data = res.json;
    return data is Map ? Map<String, dynamic>.from(data) : null;
  }

  Future<void> _load() async {
    setState(() {
      _loading = true;
      _error = '';
    });
    try {
      final data = await _call('GET');
      if (!mounted) return;
      if (data == null) {
        setState(() {
          _error = tr('transmission.actionFailed');
          _loading = false;
        });
        return;
      }
      setState(() {
        _savedPort = (data['peerPort'] as num?)?.toInt() ?? 51413;
        _upnp = data['upnp'] == true;
        _activePort = (data['activePort'] as num?)?.toInt() ?? 0;
        _portKnown = data['portKnown'] == true;
        _portOpen = data['portOpen'] == true;
        _port.text = '$_savedPort';
        _loading = false;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _error = '$e';
        _loading = false;
      });
    }
  }

  Future<void> _save() async {
    final port = int.tryParse(_port.text.trim()) ?? 0;
    if (port < 1024 || port > 65535) {
      NasSnack.show(context, tr('transmission.settings.portInvalid'));
      return;
    }
    setState(() => _saving = true);
    try {
      final data = await _call('POST', body: <String, dynamic>{
        'peerPort': port,
        'upnp': _upnp,
      });
      if (!mounted) return;
      if (data == null || data['ok'] == false) {
        NasSnack.show(
          context,
          '${tr('transmission.actionFailed')}: ${data?['message'] ?? ''}',
        );
        return;
      }
      NasSnack.show(context, tr('transmission.settings.saved'));
      // 重新拉一次：新端口刚绑定，端口探测要过一会儿才有结论
      await _load();
    } catch (e) {
      if (mounted) NasSnack.show(context, '$e');
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    if (_loading) {
      return Center(
        child: Text(
          tr('common.loading'),
          style: TextStyle(fontSize: NasTokens.fontCaption, color: context.nasTextSecondary),
        ),
      );
    }
    return Align(
      alignment: Alignment.topCenter,
      child: SingleChildScrollView(
        padding: const EdgeInsets.all(NasTokens.spaceMd),
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 720),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              if (_error.isNotEmpty) ...[
                Text(
                  _error,
                  style: TextStyle(fontSize: NasTokens.fontCaption, color: scheme.error),
                ),
                const SizedBox(height: NasTokens.spaceSm),
              ],
              NasPanel(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      tr('transmission.settings.connectionTitle'),
                      style: TextStyle(
                        fontSize: NasTokens.fontTitle,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                    const SizedBox(height: NasTokens.spaceSm),
                    Text(
                      tr('transmission.settings.portHint'),
                      style: TextStyle(
                        fontSize: NasTokens.fontCaption,
                        color: context.nasTextSecondary,
                      ),
                    ),
                    const SizedBox(height: NasTokens.spaceMd),
                    Text(
                      tr('transmission.settings.port'),
                      style: TextStyle(fontSize: NasTokens.fontCaption),
                    ),
                    const SizedBox(height: 6),
                    SizedBox(
                      width: 200,
                      child: TextField(
                        controller: _port,
                        keyboardType: TextInputType.number,
                        inputFormatters: [FilteringTextInputFormatter.digitsOnly],
                        decoration: const InputDecoration(
                          border: OutlineInputBorder(),
                          isDense: true,
                        ),
                      ),
                    ),
                    const SizedBox(height: NasTokens.spaceSm),
                    _statusLine(scheme),
                    const Divider(height: NasTokens.spaceLg),
                    Row(
                      children: [
                        Expanded(
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: [
                              Text(
                                tr('transmission.settings.upnp'),
                                style: TextStyle(fontSize: NasTokens.fontCaption),
                              ),
                              const SizedBox(height: 4),
                              Text(
                                tr('transmission.settings.upnpHint'),
                                style: TextStyle(
                                  fontSize: NasTokens.fontMicro,
                                  color: context.nasTextSecondary,
                                ),
                              ),
                            ],
                          ),
                        ),
                        Switch(
                          value: _upnp,
                          onChanged: (v) => setState(() => _upnp = v),
                        ),
                      ],
                    ),
                    const SizedBox(height: NasTokens.spaceMd),
                    Align(
                      alignment: Alignment.centerRight,
                      child: FilledButton(
                        onPressed: _saving ? null : _save,
                        child: Text(tr('transmission.settings.save')),
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }

  /// 端口连通性：开放 / 未开放 / 探测中 —— 没开放时外网 peer 连不进来，做种没有上传
  Widget _statusLine(ColorScheme scheme) {
    final port = _activePort > 0 ? _activePort : _savedPort;
    final (IconData icon, Color color, String text) = !_portKnown
        ? (Icons.hourglass_empty, scheme.outline, tr('transmission.settings.portUnknown'))
        : _portOpen
            ? (
                Icons.wifi_tethering,
                context.nasSuccess,
                tr('transmission.settings.portOpen', {'port': '$port'}),
              )
            : (
                Icons.wifi_tethering_off,
                scheme.tertiary,
                tr('transmission.settings.portClosed', {'port': '$port'}),
              );
    return Row(
      children: [
        Icon(icon, size: 14, color: color),
        const SizedBox(width: 6),
        Expanded(
          child: Text(
            text,
            style: TextStyle(fontSize: NasTokens.fontMicro, color: color),
          ),
        ),
      ],
    );
  }
}
