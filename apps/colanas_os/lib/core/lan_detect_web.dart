/// Web 端拿不到网卡列表（浏览器沙箱），一律按「不在局域网」处理。
Future<List<String>> localIPv4() async => const <String>[];
