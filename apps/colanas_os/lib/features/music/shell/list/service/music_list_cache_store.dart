/// 歌单列表缓存的落盘后端选择：桌面/移动写文件，Web 只留内存。
library;

export 'music_list_cache_store_stub.dart'
    if (dart.library.io) 'music_list_cache_store_io.dart';
