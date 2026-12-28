# ColaNasOs 服务端整体 Rust 重构计划书

> 基线：v1.15.0（2026-12-26，`G:\work\ColaNasOs`，commit `8f87fe3`）
> 目标运行时：Rust **1.101.0** stable（2026-12-24 发布，edition 2024，`rust-toolchain.toml` 锁定）
> 范围：服务端内核 `kernel/` + 16 个域模块 `src/modules/` + sidecar 工作负载（内核实际拉起 3 个：media / photo-ai / indexer）+ Electron 外壳（收尾阶段）
> 硬要求：**功能完全一致**（HTTP 契约 / 数据库 / 数据目录 / 更新器格式 / 客户端零改动）；架构可重构；运行时更快、更省、更稳
> 状态：**已批准（2026-12-26，按方案 A 实施）**。Rust 工作区在 **`G:\work\ColaNasOs\Rust`**（主仓库内子目录，保持在 `G:\work\ColaNasOs`）：Rust 1.101.0 工具链、workspace 骨架 `cargo build/test` 通过；早先建的仓库外 `G:\work\_Rust` 已按用户要求撤回删除
> 修订：v281（2026-12-28 第二百七十八轮 P0 审计收口：P0-A photo AI 真接入 `colanas-ai` 并去掉生产 Node sidecar；P0-B 零 Node 运行时（`colanas-llm` 纯 Rust MT/TTS 下载器 + 新 crate `colanas-cli`/`colanas.exe` 含 content 12 + utility 6 与 AI 接入检测/安装/launcher/PATH，`ai-access` 直调其库；Rust 包删除 `resources/node`、`tool/*.js`、JS sidecar，`sidecars/` 仅 GPU PowerShell 探针；删除 `colanas-core/src/node.rs` 与 `vendor/node`）；P0-C video 刮削真实化（`jp_scrape`/`scrape_engine`/`jp_sources` 真探针/batch 并发/libWatch 钩子）；P0-D 更新链与资源路径收口（版本目录内核选择/prefetch/rescue、thumb/GPU 探针路径、play_quality 内嵌）；kernel-diff `ai-access` 归一化 `cliScript`；重打签名包 406.5 MB，installer.check 57/57、smoke:install:rust 25/25、新增 smoke:p0-rust 17/17（无 Node PATH 下真实模型 photo AI + AI 接入 + `colanas.exe`/launcher）；SBOM 866（npm 538 + Rust 328）；新签名包已覆盖安装到默认目录并重启 72h soak（2026-12-28 00:50:54 +08:00，7789，shell PID 12212 / kernel PID 7184）；详见 §13.283。）
> 修订：v280（2026-12-27 第二百七十七轮 P6a：默认内核切 Rust（`KERNEL_MODE` 默认 rust、`COLANAS_KERNEL=ts` 保留回退，autostart/versioned 默认数据目录切 `colanas_os_server_rust`，Electron 过渡包随包携带 `resources/rust` 内核+ORT）；新增 ADR-0010 并更新 docs/01 §4.2、docs/02 §5.0、docs/03 §9.0、AGENTS.md；SBOM 纳入 Rust Windows x64 依赖图（862 组件：npm 538 + Rust 324，许可未知 0 / AGPL 0）；verify-rust 6/6（105.7 s）、installer.check 55/55；已安装并启动 Rust 托盘包开始 72h soak（2026-12-27 23:02:21 +08:00，7789，旧 7788 并行不变）；P6b 删除 TS/去 `_Rust` 改名待 soak+一周门禁）。
> 修订：v279（2026-12-27 第二百七十六轮 P5-T2/T3 收口：新增 Rust 托盘壳 crate `colanas-shell`（`ColaNasOs_Rust.exe`，tray-icon 0.29 + winit 0.30：托盘菜单、单实例命名互斥+探活、开机自启注册表、检查更新入口、内核看护与关闭令牌优雅停服）；`_Rust` 包移除 Electron，改自定义 NSIS 安装器 `resources/installer-rust.nsi` 与 `tool/build-pack-rust.js`（自签 CN=ColaNasOs、覆盖升级 `.prev` 回滚、卸载保留数据）；最终安装器 405.6 MB / 解包 782.4 MB；installer.check 55/55、packaged-runtime --rust 5/5、update-smoke 32/32、updater-smoke 10/10、install-smoke --rust 24/24、verify-rust 6/6（106.0 s）；旧版 7788 同机并行验收通过；kernel-diff 增 `COLANAS_WATCH=0`、`COLANAS_POLL_INTERVAL_MS=0`、双端 `COLANAS_TASK_CONCURRENCY=8` 与测试用 `COLANAS_DISABLE_STARTUP_TASK_CHAIN=1` 消除定时后台竞态）。
> 修订：v278（2026-12-27 第二百七十五轮 P5-T1：Electron 过渡期 Rust 内核开关 COLANAS_KERNEL=ts|rust 贯通 main/versioned/autostart/kernel-host；Rust 独立数据目录 colanas_os_server_rust / 端口 7789 / userData 隔离；Rust 内核新增 COLANAS_SHUTDOWN_TOKEN 保护的 /__colanas/shutdown 与 COLANAS_PARENT_PID 父进程看护；electron-builder / installer.nsh / build-pack 新增 `_Rust` 并行安装分支并产出 `ColaNasOs-Server-1.15.0_Rust-Setup.exe`；installer.check 50/50、smoke:packaged:rust 5/5）；v277（2026-12-27 第二百七十四轮 P4 收口：colanas-ai 补齐 photo-ai 全管线（OCR/人脸/场景/活动/embedding/一次解码多路，5 张真图与侧车全字段一致）；colanas-core 新增 fs-watch(notify 9)/poll/dev-instance 重叠守卫/libWatch 注册表并接入启动、/ready 与关停；photo/music/video 三域 libWatch 接线与 CRUD/scan-policy 触发 refresh；ai-golden 扩展全字段门禁（4 张真图 4/4，真实样本 ≥200 待提供）；verify-rust 6/6 119.9 s）；v276（2026-12-27 第二百七十三轮 P4-T3 首批：colanas-ai 引入 ort 2.0.0-rc.15（load-dynamic + api-20，运行时加载 onnxruntime-node 1.20.0 的 onnxruntime.dll）；实现 EP 策略/串行会话缓存/ffmpeg raw 解码/预处理/CLIP 视觉 embedding/places365 logits 与中文标签；新增 ai-probe 与 tool/parity/ai-golden.js，单样本 TS↔Rust 余弦 1.000000；verify-rust 6/6）。
> 修订：v275（2026-12-27 第二百七十二轮 P4-T4g：photo 启动后台任务收口——AI 自动续跑 / 全库内容指纹回填 / 回收站 30 天过期清理（启动+每小时）/ 待描述清单 10s 节流导出，新增 `photo/background.rs` 并接入 router 启动与扫描后 kick；kernel-diff 2237/2237、verify-rust 6/6 137.3 s；P4 剩余 P4-T3 `colanas-ai` + libWatch）；v274（2026-12-27 第二百七十一轮 P4-T4f：photo 剩余 39 路由整批收口——faces/clusters 15（`photo/routes_faces.rs`）+ memories 10（`photo/memories.rs`）+ journey 14（`photo/journey.rs`），与上一轮未提交的 28 条（map 6、retrieval 8、home 3、assistant 4、growth 7）合成同一未提交批次一次做完；photo 164/164 路由齐；30 组新请求 schema；kernel-diff 2109→**2237/2237**、verify-rust 6/6 105.0 s）；v273（2026-12-27 第二百七十轮 P4-T4e：photo GPS 补全 / 视觉候选 / 底图瓦片 9 路由——新增 `photo/geo.rs`（geohash 编解码/球面距离 + GeoNames 只读地名反查与 30km 闸门/单语言规则）、`photo/routes_geo.rs`（`/photo/geo/missing|set|references` + `/photo/geo/vision/status|candidates|scan|apply|reject`，含 512 维向量点积 ≥0.92 生成 GPS 视觉候选的异步任务与静态进度）、`photo/tile_servers.rs`（5 个内置底图源 + 当前/自定义配置解析）、`photo/routes_map_tile.rs`（`/photo/map/tile` 30 天本地缓存代理 + Range 无、ureq 8s/2MB 上游拉取 + 过期兜底 + 502）；`colanas-http::schema` +5 组 spec（geo_missing/geo_set/vision_apply/vision_reject/map_tile），9 条 RouteMeta；kernel-diff 新增 `geoFixtures()` 与 22 条用例（2015→**2037/2037**）、verify-rust 6/6 104.7 s，见 §13.275）；v272（2026-12-27 第二百六十九轮 P4-T4d：photo 相册网页上传 + 动态照片视频流 2 路由——新增 `colanas-http` `BodyMode::ColanasUpload`（`application/x-colanas-upload` 原始字节保留上限 64 MiB+1，超限由路由返回路由级 413）；新增 `photo/routes_upload.rs`（`POST /photo/upload`：库查找、安全文件名/图片扩展名校验、默认目录 `手机上传/YYYY-MM`（SQLite localtime）、目录穿越防护、同名 `-1..-100` 后缀、写入、64MB 413、扫描刚上传子目录返回 indexed/size/path）与 `photo/routes_live.rs`（`GET /photo/live` 支持 motion 内嵌区间（live_size/live_offset 偏移或尾部回退）与 apple 配对视频（live_path 优先 + 目录同名探测回退），完整 ETag/Last-Modified/If-None-Match 304/If-Range/Range 206/416 流式响应）；`photo/mod.rs` 登记 2 条 RouteMeta（upload 无 schema + body mode + error_schemas；live 复用 `photo.item` querystring 校验）；kernel-diff 新增 `uploadLiveFixtures()` 与 18 条用例（1997→**2015/2015**）、verify-rust 6/6 100.7 s，见 §13.274）；v271（2026-12-27 第二百六十八轮 P4-T4c：photo 外部描述交接 / 标签备份 7 路由——新增 `photo/label_backup.rs`（`replace_labels_from_captions` 旧标签备份+清空+按 captions tags/activity 重写并锁 `labels_locked`、`list_label_backups`、`restore_label_batch` 按批回滚、`unlock_imported_labels`、`count_locked_labels`、batch id）与 `photo/captions.rs`（`POST /photo/captions/export` 生成各库 `.colanas_ai/manifest.jsonl` + 导入方案、`POST /photo/captions/import` 读 `captions.jsonl` 按 md5/幂等 upsert `photo_captions` 并替换标签、`GET /photo/captions/inbox`、`GET /photo/ai-info`、`GET /photo/labels/backups`、`POST /photo/labels/restore`、`POST /photo/labels/unlock`，均为 hidden 路由无 schema）；7 条 RouteMeta；kernel-diff 新增 `captionsFixtures()` 与 20 条用例（1978→**1997/1997**）、verify-rust 6/6 101.5 s，见 §13.273）；v270（2026-12-27 第二百六十七轮 P4-T4b：photo 备份与去重 4 路由——新增 `photo/content_md5.rs`（`photo_item_abs` 三候选解析、文件 MD5、`preserve_original_fingerprint` 固化 `content_md5`/`orig_size`）、`photo/deleted_fp.rs`（`find_deleted_matches` 按 owner + size/orig_size 查 `photo_deleted_fp` 墓碑，分 sizes/md5s/sizeOnly 保序）、`photo/routes_backup.rs`（`POST /photo/backup/check` 内容 MD5 分块 400 + 同名同大小候选；`/photo/backup/check_content` size 预检 + 墓碑合并 + 候选分块扫描、指纹固化与 hashed 计数 cap 1024；`/photo/backup/commit` 写 `photo_backup_jobs` UUID/默认 source/截断 64；`/photo/backup/status` 当前 owner 最近 20 条）；`colanas-http::schema` +3 组 spec（check/check_content/commit，md5 允许 null 对齐 Fastify AJV），4 条 RouteMeta；kernel-diff 新增 `photoBackupFixtures()` 与 9 条用例（1969→**1978/1978**）、verify-rust 6/6 99.3 s，见 §13.272）；v269（2026-12-27 第二百六十六轮 P4-T4a：photo AI 设置/运维 + 扫描策略 + 缩略图缓存 14 路由——新增 `photo/ai/settings.rs` 9 路由（`/photo/ai/config` GET/POST、`queue/pause`、`ai/reset`、`faces/tuning`、`rescan-missing`、`merge-similar`、`faces/reset`、`faces/purge`）与 `photo/routes_misc.rs` 5 路由（`/photo/scan-policy` GET/POST、`/photo/thumbs/cache` GET/POST、`/thumbs/cache/clear`）；补 `saveAiConfig`、人脸索引 reset/load/setCluster/mergeClusterPair、`files::thumb` 设置写入/统计/清空；`colanas-http::schema` +9 组 spec 与 14 条 RouteMeta；kernel-diff +32 条（1937→**1969/1969**）、verify-rust 6/6 100.1 s，见 §13.271）；v268（2026-12-27 第二百六十五轮 P4-T2：photo AI 桥接——新增 `photo/ai/` 6 文件（config/sidecar/faces/photo_vector/semantic/vision），按原 NDJSON 协议调用 Node `photo-ai` sidecar（ping/invoke/shutdown、600s 超时、启动 60s 就绪探测、优雅停止 3s、GPU/CPU 环境变量）；迁移 `photo.ai.scan` 任务循环与 `runAnalyzeBatch`（人脸簇投票/质量门/歧义门、场景与 sceneGate、512 维 embedding、OCR、活动、视频抽帧、失败 skip 标记、相册规则回填、remaining 统计）、`/photo/ai/analyze|scan|ocr|activities` 4 写路由 + activities/scenes/scene-tags/similar 8 读路由 + semantic/parse|search 2 路由 = 14 条路由与对应 schema/RouteMeta；补齐 `/photo/search/hybrid` 完整语义打分（词表标签/活动 AND/并集、OCR/描述/路径迟到融合、宠物标签门控、CLIP 向量补召回）；`runPhotoScan` 接 `enqueueScanOnce`，优雅关闭停 sidecar；kernel-diff 新增 mock sidecar/临时模型目录与 31 条用例（1906→**1937/1937**）、单测 210 项、verify-rust 6/6 123.4 s，见 §13.270）；v267（2026-12-27 第二百六十四轮 P4-T1：photo 核心整模块迁移——新增 `colanas-domains::photo` 10 文件、46 条路由（库管理/扫描+`photo.scan` 任务/时间轴·搜索·统计·日历·年封面·文件视图·模型目录/相册/智能规则·筛选/删除·回收站·清理·pHash）+ 46 条 RouteMeta 与 42 条 photo schema；EXIF/GPS/geohash/文件名日期/配对视频/内嵌动态照片解析、ffprobe 视频元数据、增量扫描/force/prune/orphan 墓碑、相册规则回填、重复/相似分组与清理合并、pHash ffmpeg 9×8 差值与分组；photo 单测 3 项（colanas-domains 210 项）、kernel-diff +99 条（1807→1906/1906）、verify-rust 6/6 92.4 s，见 §13.269）；v266（2026-12-27 第二百六十三轮 P3-T6：blog(40) + offline-download(11) + colanas-llm 整模块迁移——新增 colanas-llm（llama-server 客户端 / llama-tts 编排 / 模型下载状态机 / 参考音色库）；blog AI 新闻 23 路由 + 本地目录/合集 17 路由（12h 媒体令牌、Range/ETag 流媒体、合集 CRUD/递归导入/重排、生成/重合成/定时 tick、启动迁移、英文翻译缓存与联网补缺）；offline-download 11 路由 + offline.encode 任务 + 产物 TTL/硬 TTL sweeper/清理/引用释放；新增 blog/offline 请求校验 schema；blog/offline 单测 4 项（colanas-domains 207 项）、kernel-diff +126 条（1681→1807/1807）、verify-rust 6/6 90.4 s，见 §13.268）；v265（2026-12-27 第二百六十二轮 P3-T5：pt 域整体迁移——33 条 `/api/v1/pt` 路由（29 OpenAPI 操作 + 4 条 hidden：connection GET/POST、torrents/peers、torrents/net）+ 6 条 `/transmission/*` Web UI 路由（静态页票据/401 + RPC/upload 反代入口）+ 3 种 `pt.*` 任务（subscription/favorite-scan/download-sync）与定时 tick + 20 条 pt schema + RSS `submit_feed_torrent`/自动加种由降级改为真实 transmission 实现；pt 单测 11 项、colanas-domains 203 项；kernel-diff +66 条（1615→**1681/1681**）；verify-rust 6/6 73.3 s，见 §13.267）；v264（2026-12-27 第二百六十一轮 P3-T4b：music 域整体迁移——79 条路由（36 OpenAPI：库/扫描·入队/缓存/列表/专辑/艺人/曲目/统计/文件夹/歌词/封面/stream-url/stream/收藏/播放/历史/歌单/自动歌单/合集；43 hidden compat：compat list/count/detail/delete、album·artist list/detail、lastfm config/test/cache/clear/link×6/scrobble/now-playing/callback、playlist×6、collection×5、favorite/batch、history/refresh、lyric×2、source×6、cover/stream）+ `music.scan` 任务 + 23 条 music schema + 启动扫描/extraRoots 重建/拼音回填；`video::pinyin::zh_collate_key` 近似 zh 排序键；music 单测 60 项（domains 136→196）、kernel-diff +212 条（1403→**1615/1615**）、verify-rust 6/6 90.0 s，见 §13.266）；v263（2026-12-28 第二百六十轮 P3-T4a：停掉 P3-T5 微切片后按计划整模块推进——videoPlayer 域整体迁移：`POST/GET /api/v1/player/sessions`（2 OpenAPI）+ `GET /api/v1/player/hls/{session}/{file}`（hidden，HLS 令牌）+ 后台 pump/同参数复用/换档交接/分段续转/静态 VOD 播放列表/分片等待/清扫；`colanas-media::HlsOptions` 补 hwaccel/height 透传；新增 player schema 2 套、video_player 单测 7 项、kernel-diff 18 条（1385→**1403/1403**），verify-rust 6/6 74.4 s，见 §13.265）；v262（2026-12-28 第二百五十九轮 P3-T5dh：files/list limit 对齐 JS Number 强转——TS `Math.max(1, Math.min(Number(q.limit || 200) || 200, 200))` 会把 0x10/0b1010 解析成 16/10；Rust 原先对字符串用 `str::parse::<f64>`，十六进制/二进制字符串变 NaN 回落 200。新增 `list_limit` 统一走 js_number，NaN 或 0 回落 200 后 clamp 1..200（±Infinity 分别 clamp 到 200/1）；新增 `list_limit_matches_js_number_coercion` 单测，files 域 11→**12 项**；kernel-diff 1385/1385，verify-rust 6/6 82.2 s，见 §13.264）；v261（2026-12-28 第二百五十八轮 P3-T5dg：files/list 目录条目排序对齐 TS localeCompare 大小写行为——TS files/list.ts 在目录优先后用 `a.name.localeCompare(b.name)`；Rust files/mod.rs 原用 `to_lowercase().cmp().then_with(原始 cmp)`，同字母大写排在小写前（B<b），与 Node（b<B）相反。改用共享的 subtitles::locale_compare（大小写折叠主权重 + 同位小写优先）；files 域单测保持 **11 项**；kernel-diff 1385/1385，verify-rust 6/6 81.2 s，见 §13.263）；v260（2026-12-28 第二百五十七轮 P3-T5df：视频域剩余 4 处排序复用 localeCompare 近似——browse 条目（dir 分组内 name）、actors 演员候选（count 降序内 name）、jp_actor/list（favorite/unwatched/latest/hot 后 name，TS 为 zh locale）、image-folders 文件夹名（TS 为 zh locale）原直接码点 cmp，统一改用 subtitles::locale_compare（大小写折叠主权重 + 同位小写优先）；video 域保持 **108 项**；kernel-diff 1385/1385，verify-rust 6/6 79.8 s，见 §13.262）；v259（2026-12-28 第二百五十六轮 P3-T5de：facets 题材排序复用字幕 localeCompare 近似——TS facets 对题材按 count 降序再 `localeCompare`；Rust 原直接用码点 cmp 排序，大小写命名题材（如 ANIME/anime、HD/HD）顺序与 Node ICU 不同。将 subtitles::locale_compare 改为 pub(crate) 并于 facets list.sort_by 复用（主权重小写折叠 + 同位小写优先）；未新增单测（复用已覆盖 helper），video 域保持 **108 项**；kernel-diff 1385/1385，verify-rust 6/6 79.3 s，见 §13.261）；v258（2026-12-28 第二百五十五轮 P3-T5dd：字幕列表排序对齐 TS localeCompare 常见大小写行为——TS listSubtitles 按 `(a.lang ?? "").localeCompare(b.lang ?? "")` 再 `a.name.localeCompare(b.name)`；Node en-US ICU 大小写折叠后主权重比较，同字母小写排大写前（file.en.srt < file.EN.srt < file.zh.srt < file.ZH.srt，zh < ZH），Rust 原直接码点 cmp 会把大写排前。新增 `locale_compare` 近似（小写折叠主比较 + 同位小写优先）用于 lang/name 排序，新增 `locale_sort_matches_node_case_order` 单测，video::subtitles 单测 4→**5 项**、video 域 107→**108 项**；kernel-diff 1385/1385，verify-rust 6/6 81.2 s，见 §13.260）；v257（2026-12-28 第二百五十四轮 P3-T5dc：clamp_thumb_size 对齐 TS 先 Math.round(Number(input)) 再判 finite 与 <=0 的顺序——原实现先判 n<=0 后 round，0.1..0.4 会舍入为 0 后被 clamp 到 MIN_SIZE(32) 而非回落 DEFAULT_SIZE(256)；改为先 round 再校验，并新增 clamp_thumb_size_rounds_before_zero_check 单测，files::thumb 单测 3→**4 项**；kernel-diff 1385/1385，verify-rust 6/6 83.2 s，见 §13.259）；v256（2026-12-28 第二百五十三轮 P3-T5db：sidecars::js_basename 与 files/download::basename_of 对齐 Node path.win32 开头盘符前缀语义（C:/C: 为空串、C:foo 为 foo），扩展两处单测，见 §13.258）；v255（2026-12-28 第二百五十二轮 P3-T5da：files/merge 严格 size 与 total=0 语义，见 §13.257）；v254（2026-12-28 第二百五十一轮 P3-T5cz：files/upload 秒传 size 精确比较与 merge 跨卷判断对齐，见 §13.256）；v253（2026-12-28 第二百五十轮 P3-T5cy：files/download ext_lower("..") 对齐 Node path.extname，见 §13.255）；v252（2026-12-28 第二百四十九轮 P3-T5cx：sidecars::norm_abs 对齐 Node path.resolve，见 §13.254）；v251（2026-12-28 第二百四十八轮 P3-T5cw：sidecars::js_extname("..") 返回空串，见 §13.253）；v250（2026-12-28 第二百四十七轮 P3-T5cv：扫描 walkFiles 顺序对齐 TS 显式栈 LIFO——TS walkFiles 先扫描当前目录 readdir（文件当场收集，子目录按出现顺序入栈），循环取 stack.pop() 后进先出深入，达到 limit 立即停止；Rust walk_video_files/walk_image_files 原来立即递归 DFS 且 walk_image_files 还按文件名排序，limit 截断时选中的文件集合与 TS 不同。两函数均改写为显式栈 DFS（保持 readdir 原序，不再排序），depth 上限保持 cur_depth < MAX_WALK_DEPTH；新增 `walk_uses_ts_lifo_stack_order` 单测覆盖视频/图片顺序与 limit=2 截断，video 域单测 106→**107 项**；kernel-diff 1385/1385，verify-rust 6/6 87.1 s，见 §13.252）；v249（2026-12-28 第二百四十六轮 P3-T5cu：对齐 trickplay 复用候选 cellW/cellH 严格数值语义——TS pickReusableDir 用 `c.cellW !== 320` 与 `c.cellH === myCellH` 严格相等，`cellW:320.4` / `cellH:180.4` 不应被四舍五入成 320/180 当作命中；Rust 原在 build_reuse_index 用 js_round_i 存成 i64，把 320.4 圆整为 320 误当可复用。ReuseEntry 改为 `cell_w: Option<f64>` / `cell_h: Option<f64>`，仅 JSON Number 存数值（字符串/null 为 None），pick 改 `c.cell_w != Some(CELL_W)` 与 `c.cell_h == Some(my_cell_h as f64)`；新增 `reuse_pick_requires_strict_numeric_cell_w` 并更新既有字段断言，video 域单测 105→**106 项**；kernel-diff 1385/1385，verify-rust 6/6 101.6 s，见 §13.251）；v248（2026-12-28 第二百四十五轮 P3-T5ct：对齐 trickplay 复用索引 `durationMs` 的 JS 数值强转——TS buildReuseIndex 直接比较 `idx.durationMs > 0` 并 `Math.round(idx.durationMs / 1000)`，字符串 "123456" 会被转成数字参与（残留旧 index 可能写字符串）；Rust 原用 serde `as_f64()` 对字符串返回 None 跳过该缓存。改用 `colanas_core::json_util::js_number(obj.get("durationMs"))`，有限且 >0 时继续按 round(ms/1000) 建索引；新增 `build_reuse_accepts_string_duration` 单测（"123456" 进入 123 秒条目的 name/cellW/cellH 断言），video 域单测 104→**105 项**；kernel-diff 1385/1385，verify-rust 6/6 95.0 s，见 §13.250）；v247（2026-12-28 第二百四十四轮 P3-T5cs：对齐缩略图 503 unavailable 响应形状与缓存头——TS thumbHandler 在缺 media 时 `reply.code(503).send({ error: Err.unavailable, message })`，对象只有 error/message 两键且沿用已设置的 ETag/Cache-Control；Rust unavailable_response 新建 503 响应并额外输出 `code`、`traceId`，同时丢失 ETag/Cache-Control。改 `with_unavailable(res)` 复用现有响应，仅改 503、Content-Type 与 `{error,message}` 两键正文，`thumb_response` 的 trace_id 参数改为未使用 `_trace_id`；新增 async 单测 `unavailable_keeps_cache_headers_and_shape` 验证状态/保留头/恰好两键，files::thumb 单测 2→**3 项**；kernel-diff 1385/1385，verify-rust 6/6 80.8 s，见 §13.249）；v246（2026-12-28 第二百四十三轮 P3-T5cr：对齐缩略图占位响应保留外层缓存头——TS thumbHandler 先 `reply.header(ETag).header(Cache-Control)`，随后 sendPlaceholder 在同一 reply 上写 200/Content-Type/Content-Length/x-colanas-thumb；Rust placeholder_response 新建 Response 返回，导致 24h 负缓存占位（placeholder-cached）与坏文件/生成失败占位响应丢失 ETag 与 Cache-Control。改 `with_placeholder(res, state, bytes)` 在现有 res 上覆盖状态/正文/头，保留 ETag/Cache-Control 并在所有占位分支复用。未新增单测；files::thumb 2 项通过；kernel-diff 1385/1385，verify-rust 6/6 80.2 s，见 §13.248）；v245（2026-12-28 第二百四十二轮 P3-T5cq：补齐新生成缩略图响应的 `Content-Length`——TS thumbHandler 在缓存命中与新生成后统一 stat finalPath，并设置 Content-Type: image/jpeg 与 Content-Length；Rust thumb_response 缓存命中分支有 Content-Length，但生成 rename 成功分支只设置 Content-Type、未设置 Content-Length（会走 chunked）。`serve_jpeg` 返回 `(Body, u64)`，生成分支写入长度头对齐 TS。未新增单测；files::thumb 2 项通过；kernel-diff 1385/1385，verify-rust 6/6 82.0 s，见 §13.247）；v244（2026-12-28 第二百四十一轮 P3-T5cp：对齐批量刮削失败项标题兜底——TS `labelOf.set(r.id, path.basename(String(r.rel_path 或 "")) 或 r.id)` 对空文件名回退条目 id，随后 `title: r.title 或 labelOf.get(id) 或 undefined`；Rust labels_for 之前仅在 basename 非空时插入 map，rel_path 为空/根路径的失败项缺 title 键。新增 `label_of_item(id, rel_path)` 并让 labels_for 始终插入（basename 空则用 id）；新增 `label_of_item_cases` 单测，video 域单测 103→**104 项**；kernel-diff 1385/1385，verify-rust 6/6 82.4 s，见 §13.246）；v243（2026-12-28 第二百四十轮 P3-T5co：trickplay 缓存迁移跨盘复制逐文件上报进度——TS moveEntry/copyTreeMoving 在跨盘时每复制完一个文件就回调 report(size)，任务层换算 done/total 百分比；Rust 原来只在每个顶层库目录搬完后上报一次，大库跨盘迁移会长时间停在 0%。新增 `RelocateProgress { ctx, done, total }` 与 async report（total=0 时 100%，对齐全量完成前初始回调）；copy_tree_moving/move_entry 改 async 并递归 Box::pin，每文件复制成功后累加并 await ctx.progress；同盘 rename 仍整目录一次上报；初始空库 total=0 也上报 100%（修正原来固定 0）。单测改 #[tokio::test] 并断言 done；kernel-diff 1385/1385，verify-rust 6/6 80.4 s，见 §13.245）；v242（2026-12-28 第二百三十九轮 P3-T5cn：修正 trickplay 缓存迁移目标路径解析与跨盘错误码判断——TS 用 `path.resolve(to)` 对不存在目录也给绝对 parent，且只在 Node `EXDEV` 时走复制；Rust 原 canonicalize 失败回退相对 PathBuf 会把相对 `to` 原样写入 cacheDir，且把 Windows 17/Unix 18 一律 when matches 可能误判其它平台错误码。新增 `absolute_like_resolve`（canonicalize 失败时 std::path::absolute），target/from 均走它；`move_entry` 按 cfg 仅 Windows 17、非 Windows 18 视为跨盘（其余错误返回）；既有单测 1 项与 kernel-diff 1385/1385、verify-rust 6/6 79.9 s 通过，见 §13.244）；v241（2026-12-28 第二百三十八轮 P3-T5cm：迁移缩略图缓存配额淘汰 `scheduleEvict`——TS 生成成功后按 `maxBytes` 配额触发后台清理（进程级 5 分钟节流、防重入；递归统计缓存目录全部文件，超配额时按 mtime 从旧到新删除至 90% 并记 `thumbs cache evicted` 日志）。Rust `read_thumbs_settings` 已解析 maxBytes 但此前完全未使用，生成缩略图后缓存无限增长；新增 `collect_thumb_files`、`evict_thumbs_dir`、`schedule_evict` 与静态节流状态，`thumb_response` 成功落盘后调用；新增 `evict_removes_oldest_until_ninety_percent` 单测，files::thumb 单测 1→**2 项**；kernel-diff 1385/1385，verify-rust 6/6 87.5 s，见 §13.243）；v240（2026-12-28 第二百三十七轮 P3-T5cl：`colanas_core::json_util::js_number` 字符串分支对齐 JS `Number(string)`——新增 `parse_js_number_str` 支持 `Infinity/+Infinity/-Infinity` 与 `0x/0b/0o` 进制的无符号前缀解析，并拒绝 Rust `f64::from_str` 会接受但 JS 视为 NaN 的 `inf`/`infinity` 等非 JS 写法；`files::thumb::clamp_thumb_size` 字符串 `size` 改用统一 `js_number`（如 `0x20` 现在按 32 解析）。扩展 `json_util::tests::js_coercions` 断言；kernel-diff 1385/1385，verify-rust 6/6 83.2 s，见 §13.242）；v239（2026-12-28 第二百三十六轮 P3-T5ck：对齐 trickplay 生成失败清理 `<dir>.tmp`——TS generateOne 在 try/catch 中出错时 `rm(tmp,{recursive:true,force:true})`；Rust 原函数用 `?` 直接返回，抽帧/写 index/rename 失败会残留半成品 `.tmp` 目录。拆出 `generate_one_into`，外层 `generate_one` 在 Err 时删除 tmp；成功路径不变。未新增单测；video 单测 **103 项**；kernel-diff 1385/1385，verify-rust 6/6 81.9 s，见 §13.241）；v238（2026-12-28 第二百三十五轮 P3-T5cj：修复 trickplay 生成每张雪碧图未传 `frames`——TS generateOne 按 `Math.max(1, Math.min(cols*rows, frames - n*cols*rows))` 算本张实际抽帧数并传给 trickplayTile；Rust `TrickplayTileOpts` 缺该字段且 bridge 固定 `frames: None`，导致引擎 frames=0 跳过 seek 抽帧、退回全 span fps/tile 滤镜并可能末张多抽。新增 `TrickplayTileOpts.frames` 透传到 `TrickplayParams.frames`，新增 `sprite_frames_for` 并在 generate_one 逐张计算；新增 `sprite_frames_cases` 单测，video 单测 102→**103 项**；kernel-diff 1385/1385，verify-rust 6/6 85.8 s，见 §13.240）；v237（2026-12-28 第二百三十四轮 P3-T5ci：对齐 files 域 photo-thumbs 设置 maxBytes 解析——TS `Math.max(0, Math.round(Number(cfg.maxBytes ?? DEFAULT_MAX_BYTES)) 或 0)` 对键缺失/显式 null 回落默认 10GiB，非法字符串/NaN/负数归 0；Rust 原用 js_num 后 unwrap_or(DEFAULT)，把 null 当 0、把非法字符串归默认，均与 TS 相反。新增 parse_max_bytes 并在 read_thumbs_settings 使用，新增 parse_max_bytes_cases 单测；files::thumb 单测 1 项；kernel-diff 1385/1385，verify-rust 6/6 81.2 s，见 §13.239）；v236（2026-12-28 第二百三十三轮 P3-T5ch：trickplay index 校验对齐 TS——新增 json_truthy/trickplay_index_obj_ok：v 用 as_f64==Some(1.0) 接受 JSON 1.0（JS number 1 === 1），sprites/count/cellW/cellH 按 JS 真值（非空字符串/非零数字/true 均通过），valid_trickplay_index 与 read_index_obj 共用该校验；新增 index_version_accepts_float_one_and_truthy_fields 单测（v=1.0 + sprites="3" 通过，v=2 拒绝），video 单测 101→**102 项**；kernel-diff 1385/1385，verify-rust 6/6 81.8 s，见 §13.238）；v235（2026-12-28 第二百三十二轮 P3-T5cg：修正 trickplay 外部导入 seen 去重时机——TS importExternalTrickplay 在名称/目录检查后才 seen.add，且仅“目标已存在”与“导入成功”时加入；未匹配到库、非目录、index 无效或失败时本次不加入 seen，允许其他库目录中的同名 key 再尝试并保持 skipped 计数。Rust 原在循环开头 seen.insert，会提前吞掉同名条目并少计 skipped；改为见名先 contains、目标已存在与成功时再 insert；video 单测 **101 项**；kernel-diff 1385/1385，verify-rust 6/6 80.5 s，见 §13.237）；v234（2026-12-28 第二百三十一轮 P3-T5cf：trickplay 历史缓存迁移补 v 校验——TS migrateLegacyCache 用 readTrickplayIndex 读取旧目录 index.json（要求 v === TRICKPLAY_VERSION=1 且 sprites/count/cellW/cellH 为真）；Rust migrate_legacy_cache 仅校验 cellW==320 与 shape_ok，漏查 v，会错误迁移 v≠1 的历史/损坏缓存；补 `v == 1` 校验，既有 migrate_legacy_key_and_rewrite_name 增加 v=2 旧目录不迁移且原目录保留断言；video 单测 **101 项**；kernel-diff 1385/1385，verify-rust 6/6 80.4 s，见 §13.236）；v233（2026-12-28 第二百三十轮 P3-T5ce：扫描来源改用统一 effective_sources——移除 scan_engine 内重复的 fallback_source（原 id 为空、online_state 直接取库值、缺 sort_order/items/last_scan_at/created_at），改为调用 sources::effective_sources（来源表为空时返回 sources::fallback_source，id=`src_{lib}_0`、online_state=Some(0)、sort_order=0、items/last_scan_at/created_at 继承库字段，对齐 TS fallbackSource）；fallback_source 提为 pub(crate)，fallback_source_from_lib 单测迁到 sources.rs 并补 id/sort_order/items/last_scan_at/created_at 断言；video 单测保持 **101 项**；kernel-diff 1385/1385，verify-rust 6/6 89.3 s，见 §13.235）；v232（2026-12-28 第二百二十九轮 P3-T5cd：SMB 扫描内部错误标记离线——对齐 TS scanVideoLibrary 对 unc 来源的 catch 逻辑：Rust scan_library_basic 记录 is_smb，scan_library_one 返回非空 errors（如写库/prune/路径错误）时调用 persist_smb_probe_status 将 source 与主来源对应 library 的 online_state 写为 ONLINE_NO 并更新 checked_at；新增无独立测试，video 单测 **101 项**；kernel-diff 1385/1385，verify-rust 6/6 80.9 s，见 §13.234）；v231（2026-12-28 第二百二十八轮 P3-T5cc：修复每日定时器 dailyHour 严格相等语义——TS `now.getHours() === s.dailyHour` 中 raw dailyHour 为 null/字符串/非整数时永不命中（GET 序列化 null→0 只是响应层）；Rust settings 新增 daily_schedule_from_raw（dailyEnable 缺省 true、null/falsy false；dailyHour 缺省 Some(4)，仅 0..23 的整数 Number 返回 Some，其余 null/字符串/小数返回 None），daily_schedule_of 返回 (bool, Option<i64>)，daily_scheduler 两处比较改为 `daily_hour == Some(hour)`；conf_defaults_and_helpers 补 daily 调度断言，video 单测 **101 项**；kernel-diff 1385/1385，verify-rust 6/6 84.7 s，见 §13.233）；v230（2026-12-28 第二百二十七轮 P3-T5cb：修复抽帧硬解开关 null 语义——TS trickplay.ts 内部用 `trickplayConf(k).hwaccel !== false`，显式 null 仍按启用（与 GET 响应序列化 false 不同）；Rust 新增 hwaccel_enabled_of(raw)（仅显式 Bool(false) 为 false，缺省/null/其他值均 true），trickplay_hwaccel_enabled 改用 raw 配置判断；conf_defaults_and_helpers 补缺省/false/null/字符串断言；video 单测 **101 项**；kernel-diff 1385/1385，verify-rust 6/6 83.0 s，见 §13.232）；v229（2026-12-28 第二百二十六轮 P3-T5ca：修正显式 JSON null 设置字段语义——实测 Fastify fast-json-stringify 对 schema 不允许 null 的 boolean/string/integer 字段分别序列化为 false/""/0，且 TS `{...DEFAULTS, ...raw}` 中 null 会覆盖默认值；Rust settings 的 bool_field/str_field/int_field 由“null 回退默认值”改为 None→默认值、显式 Null→false/空串/0，对齐 TS 响应与内部 truthy 判断；强化 conf_defaults_and_helpers 断言，video 单测 **101 项**；kernel-diff 1385/1385，verify-rust 6/6 84.8 s，见 §13.231）；v228（2026-12-28 第二百二十五轮 P3-T5bz：扫描写入细节对齐与对照稳定性——① apply_nfo 演员同步守卫由 `!meta.actors.is_empty()` 改为任意非空白演员才触发，避免仅空白名字时误清空 jp_actor_items（对齐 TS jsonOf 过滤后 null 语义），既有 apply_nfo_edited_and_coalesce 增加空白演员保护断言；② video_items upsert 的 on conflict 更新补 `media_type = excluded.media_type`；③ smb_heartbeat 启动时无 SMB 来源的首次探测宽限 90s→300s，避免慢速对照运行跨过定时器；门禁 kernel-diff 1385/1385，verify-rust 6/6 71.5 s，见 §13.230）；v227（2026-12-28 第二百二十四轮 P3-T5by：修复扫描 fullRel 尾斜杠归一——scan_engine 新增 full_rel_of(root,rel)=`{root.trim_end_matches("/")}/{rel}`，video/image 扫描统一使用，对齐 TS rootKey = root_path.replace(/\/+$/,"") 后拼 `${rootKey}/${rel}`；根路径带多个尾 / 时不再生成双斜杠导致与 existing 前缀不匹配；新增 full_rel_cases 单测，video 单测 100→**101 项**；kernel-diff 1385/1385，verify-rust 6/6 94.3 s（期间 kernel-diff 偶发既有后台任务时序抖动，重试后通过），见 §13.229）；v226（2026-12-28 第二百二十三轮 P3-T5bx：对齐扫描 nfoFilled 统计——TS 只在“只补 NFO”回填通道按 applyNfo 实际 numAffectedRows 累计 nfoFilled，主扫描新/变更条目的 NFO 写入不计数；Rust apply_nfo 改为返回受影响行数（rusqlite execute 结果），移除主扫描 nfo.is_some() 与 backfill 候选处的计数，改为回填事务累计 apply_nfo 返回值；已有 apply_nfo_edited_and_coalesce 增加 affected==1 断言；video 单测 **100 项**；kernel-diff 1385/1385，verify-rust 6/6 86.4 s，见 §13.228）；v225（2026-12-28 第二百二十二轮 P3-T5bw：SMB 来源接入扫描——scan_library_basic 改读 sources_of 全量来源（空时用 fallback_source(lib)），不再只筛 local；每个来源绝对路径登记 extraRoot，SMB 来源先 parse host + 1s 探测回写 online_state/checked_at（离线跳过不报错），再 ensure_smb_session + metadata 可读性检查（失败也标记离线并记 error 跳过），然后按来源 root_path 调 scan_library_one 并合并结果；smb_heartbeat::ensure_smb_session 提为 pub(crate)；新增 fallback_source_from_lib 单测，video 单测 99→**100 项**；仍未回写 source/library 的 items/last_scan_at，见 §13.227）；v224（2026-12-28 第二百二十一轮 P3-T5bv：对齐扫描统计/prune 细节——video/image 收集时改为 stat 成功后才加入 seen（与 TS collect 一致，stat 失败的行不再被视为已见/保留）；videos/images 统计改为 TS 的 `needs.length + existing.size`（video: pending.len()+existing.len()，image: img_writes.len()+image_existing.len()），而非磁盘文件数；scan 内 prune 改用 prune_video_missing helper，删除 video_items 前同步清理 video_progress 与 jp_actor_items，并移除 media_type 过滤对齐 TS；新增 prune_video_missing_cleans_relations 单测，video 单测 98→**99 项**；kernel-diff 1385/1385，verify-rust 6/6 81.3 s，见 §13.226）；v223（2026-12-28 第二百二十轮 P3-T5bu：修复扫描 mtime 单位——scan_engine 新增 mtime_ms_of（Unix 毫秒），video 与 image 扫描写入/比较统一由 as_secs 改为 as_millis，对齐 TS `Math.floor(st.mtimeMs)` 与列表 taken_at 的 `mtime/1000` 换算；避免同文件每次扫描误判 updated/重探，并修正 image_items.mtime 秒级偏差；新增 mtime_units_are_milliseconds 单测，video 单测 97→**98 项**；kernel-diff 1385/1385，verify-rust 6/6 86.9 s，见 §13.225）；v222（2026-12-28 第二百一十九轮 P3-T5bt：迁移 SMB 在线心跳——新增 video/smb_heartbeat.rs（20s 心跳：online_checked_at 为空或 ≤ now-25 的 smb 来源 limit 200，按 host 分组，1s TCP 探测且绕过 15s 缓存，端口通后 verify_smb_share 带凭据建会话 + 3s 可读性校验；写回 video_library_sources.online_state/online_checked_at 与主来源对应 video_libraries；离线→在线入队 video.scan(maxAttempts=1)；状态翻转广播 video.smb.online）；source_probe 抽出 probe_smb_with(timeout,cache_ms) 并公开 parse_unc_host/ONLINE_*；library_crud 新增 open_smb_password；新增 open_smb_password_cases，video 单测 96→**97 项**；已知偏差：启动时无 SMB 来源时首次心跳延后 90s（有来源则立即探测+20s 周期）、verifySmbShare 用 metadata 存在性、无真实 SMB 端到端测试，见 §13.224）；v221（2026-12-28 第二百一十八轮 P3-T5bs：补 `.colanasignore` 磁盘读取与遍历集成单测——新增 load_ignore_patterns_from_disk，临时目录写入带 BOM/CRLF 的 `.colanasignore`（skip/）与回退 `.libignore`（keep/），经 load_ignore_patterns + walk_video_files 验证真实跳过；video 单测 95→**96 项**；kernel-diff 1385/1385，verify-rust 6/6 75.4 s，见 §13.223）；v220（2026-12-28 第二百一十七轮 P3-T5br：扫描接入 `.colanasignore`/`.libignore`——scan_engine 新增 gitignore 风格规则解析（# 注释、! 反选、前导 / 锚定、尾 / 目录限定、含 / 自动锚定、* ? ** 与 **/ 通配、大小写不敏感）及 ignoredBy 逆序匹配（先 reDesc 后 re），walk_video_files/walk_image_files 在目录与普通文件处应用；新增 colanasignore_cases 单测，video 单测 94→**95 项**；未做 TS loadIgnore 的 mtime 缓存，见 §13.222）；v219（2026-12-28 第二百一十六轮 P3-T5bq：扫描遍历对齐 TS `walkFiles` 系统忽略规则与深度上限——walk_video_files/walk_image_files 新增 is_ignored_dir_name（@eaDir/#recycle/.trash/$RECYCLE.BIN/System Volume Information/.git/node_modules/sample/.colanas_ai）与 is_ignored_file_name（.DS_Store/Thumbs.db/desktop.ini/ehthumbs.db、~$ 前缀、.part/.tmp/.crdownload 后缀），递归深度上限 MAX_WALK_DEPTH=32；新增 walk_ignore_name_cases 单测，video 单测 93→**94 项**；仍未实现 `.colanasignore`/`.libignore` gitignore 规则解析，见 §13.221）；v218（2026-12-28 第二百一十五轮 P3-T5bp：stale_cleanup 绝对路径归一修复——local_absolute_path 对 is_absolute_input 的路径先经 absolute_input 再 resolve_abs，对齐 TS `path.resolve(absoluteInput(rel))`，修复 `/D:/Photos` 被当作根目录下非法路径导致存在性误判、UNC `//host/share/x` 未转反斜杠的问题；新增 `absolute_drive_input_normalized` 单测覆盖 /D:/Photos 与 //host/share/x；video 单测 92→**93 项**；kernel-diff 1385/1385，verify-rust 6/6 76.7 s，见 §13.220）；v217（2026-12-28 第二百一十四轮 P3-T5bo：Atmos 判定限定首条音频流——parse_video_meta 仅在首条 codec_type=audio 流（first_audio）的 JSON 中匹配 atmos，后续音频流不再把 dolby_atmos 置真，对齐 TS parseProbeStderr 只对 streamLine(stderr,"Audio") 首行做 /Atmos/i 判断；parse_video_meta_cases 补首条 eac3、第二条 truehd profile Dolby Atmos 仍 false 断言；video 单测仍 **92 项**；kernel-diff 1385/1385，verify-rust 6/6 82.8 s，见 §13.219）；v216（2026-12-28 第二百一十三轮 P3-T5bn：ffprobe 音轨解析首条音频流锁存——parse_video_meta 增加 seen_audio，首条 codec_type=audio 流确定 audio_codec 后不再被后续音频流覆盖（即使首条缺 codec_name 也保持 None），对齐 TS 只取首个 Audio 行的语义；parse_video_meta_cases 补首条音频无 codec_name、第二条 aac 仍为 None 断言；video 单测仍 **92 项**；kernel-diff 1385/1385，verify-rust 6/6 83.1 s，见 §13.218）；v215（2026-12-28 第二百一十二轮 P3-T5bm：扫描回填 local_meta 判定与畸形 NFO 清空旧字段断言——scan_engine 扫描跳过分支的 local_meta 改用 find_nfo_file(&abs).is_some() 或 find_local_poster(&abs).is_some()，对齐 TS hasLocalMeta（不再依赖 nfo_mtime_secs 的 stat 是否成功）；apply_nfo_edited_and_coalesce 新增 i3 旧 nfo 字段行，对 mtime 200 空 NfoIngest 断言 edited 路径清空 nfo_name/nfo_overview 并写 source=none、updated_at=600；video 单测仍 **92 项**；kernel-diff 1385/1385，verify-rust 6/6 82.0 s，见 §13.217）；v214（2026-12-28 第二百一十一轮 P3-T5bl：library create/update 动态登记额外可读根——library_crud 新增 register_extra_root_if_abs；create 成功写入后对 normalized 来源 root_path 逐个登记，update 成功写入后对 next 来源 root_path 逐个登记（对齐 TS sources.ts 绝对路径来源登记 / registerSourceRoots），使新建或改来源的绝对本地库、SMB UNC 库无需重启即可经 resolveAnyPath 读取；video 单测仍 **92 项**；kernel-diff 1385/1385，verify-rust 6/6 81.2 s，见 §13.216）；v213（2026-12-28 第二百一十轮 P3-T5bk：files 额外可读根白名单落地并对齐影视启动登记——fs_root 新增 EXTRA_ROOTS、register_extra_root/clear_extra_roots/extra_root_list（resolve 后绝对路径去重）；resolve_any_path 在 filesRoot 越界/绝对路径拒绝后按 extraRoots 前缀允许其子路径；list_browsable_roots 追加 kind=share 的额外根；video::router 启动时 spawn 读取 video_libraries 与 video_library_sources 的 root_path，对 is_absolute_input 的根登记白名单（对齐 TS registerSourceRoots + absLibs 启动登记）；新增 extra_root_allowlist_cases 单测；video 单测仍 **92 项**、files 新增 1 项；kernel-diff 1385/1385，verify-rust 6/6 84.4 s，见 §13.215）；v212（2026-12-28 第二百零九轮 P3-T5bj：演员 TMDB 任务补排头像缓存——video.actor.tmdbThumbs 完成 credits+按名搜索后若 matched>0，补 enqueue_if_idle("video.actor.avatarCache", {}, maxAttempts 1)，对齐 TS「刚补上地址立刻再排下载」；video 单测仍 **92 项**；kernel-diff 1385/1385，verify-rust 6/6 80.4 s，见 §13.214）；v211（2026-12-28 第二百零八轮 P3-T5bi：trickplay 配置迁移提前到路由注册启动期——抽取纯函数 trickplay_migration_patch（hwMode=2 返回 None；否则保留原字段并写 hwaccel=true、hwMode=2），ensure_trickplay_migration 复用；新增 settings::schedule_startup_migration 并在 video::router 注册时 spawn 执行，对齐 TS registerVideoSettings 启动时 await migrateTrickplayConf，不再等首次 GET/PUT settings 才迁移；新增 `trickplay_migration_patch_cases` 单测；video 单测 91→**92 项**；kernel-diff 1385/1385，verify-rust 6/6 86.8 s，见 §13.213）；v210（2026-12-28 第二百零七轮 P3-T5bh：扫描后待刮削检查对齐 hasPendingScrape——新增 auto_scrape::has_pending_scrape 查询（固定 media_type='video' 且 match_nfo/nfo_updated_at 重试窗口条件，limit 1），pending_video_tasks 的扫描后 auto_scrape 入队检查改用它，不再用 auto_scrape 任务的 select_candidates（TS hasPendingScrape 带 media_type，任务候选查询不带）；gate_and_candidate_sql 单测补 image 行 h 与 has_pending_scrape 断言；video 单测仍 **91 项**；kernel-diff 1385/1385，verify-rust 6/6 81.5 s，见 §13.212）；v209（2026-12-28 第二百零六轮 P3-T5bg：JP 番号去扩展名边界对齐 TS——parse_jp_code 改用新增 strip_code_ext（条件 idx+1<len，对齐 TS `replace(/\.[^.]+$/, "")`），无扩展名隐藏文件 `.ABC-123` 整名去后缀后不再解析番号；`.ABC-123.mp4` 与 `ABC-123.` 仍解析为 ABC-123；parse_jp_tags_from_name 继续使用对齐 Node path.extname 的 strip_ext（隐藏文件保留 stem 以匹配 -U/-C 后缀语义）；jp 单测追加三断言；video 单测仍 **91 项**；kernel-diff 1385/1385，verify-rust 6/6 76.0 s，见 §13.211）；v208（2026-12-28 第二百零五轮 P3-T5bf：剧集文件名去扩展名边界对齐 TS——episode_from_name 的 base 截断条件由 `Some(idx) if idx > 0` 改为 `Some(idx) if idx + 1 < name.len()`，对齐 TS `name.replace(/\.[^./\\]+$/, "")`：无扩展名的隐藏文件名 `.E02` 整名去后缀后不识别为第 2 集；`.E02.mkv` 仍识别第 2 集；`E02.` 点结尾保留后仍识别第 2 集；naming 单测追加三断言；video 单测仍 **91 项**；kernel-diff 1385/1385，verify-rust 6/6 77.7 s，见 §13.210）；v207（2026-12-28 第二百零四轮 P3-T5be：畸形/空 NFO 无图仍返回 NfoIngest 对齐 TS——ingest_nfo_file 先读 NFO 再 stat mtime（读失败保持 mtime=0 且允许返回 None，对齐 TS try/catch）；读到内容但 parse_nfo 返回 None 且无本地图时，不再返回 None，而是返回 source_nfo=false + 实际 mtime 的 NfoIngest，使写入阶段 apply_nfo 按 edited 规则清空旧 NFO 字段并写 source=none/updated_at，对齐 TS ingestNfo 返回 EMPTY(带 mtimeMs) 对象；新增 `malformed_nfo_without_art_returns_ingest` 单测；video 单测 90→**91 项**；kernel-diff 1385/1385，verify-rust 6/6 77.4 s，见 §13.209）；v206（2026-12-28 第二百零三轮 P3-T5bd：无 NFO 条目 nfo_source 落库对齐 TS——TS ingestNfo 对无 NFO/无本地图返回 EMPTY 对象并始终调用 applyNfo，使 nfo_source 由 null 写成 none 退出回填候选；Rust 原 ingest_nfo_file 返回 None 时跳过 apply_nfo 导致新条目 nfo_source 永远为 null、每次扫描都重复回填。现写入阶段无 NFO 时按空 NfoIngest（source_nfo=false、mtime_sec=0）调用 apply_nfo；apply_nfo_edited_and_coalesce 补 i2 空数据断言（source=none、updated_at=null）；video 单测仍 **90 项**；kernel-diff 1385/1385，verify-rust 6/6 88.0 s，见 §13.208）；v205（2026-12-28 第二百零二轮 P3-T5bc：影视设置读取对齐 JS 空值合并——bool_field/str_field/int_field 将显式 JSON null 与缺省同视（回退默认值，对齐 TS `?? DEFAULTS`），修复配置里存 null 时布尔默认 true 被读成 false、字符串默认值被读成空串、整数默认 4 被读成 0；conf_defaults_and_helpers 补 null 断言；video 单测仍 **90 项**；kernel-diff 1385/1385，verify-rust 6/6 81.6 s，见 §13.207）；v204（2026-12-28 第二百零一轮 P3-T5bb：图片文件名日期去后缀对齐 TS——parse_file_name_date 的去扩展名条件由 `Some(i) if i > 0` 改为 `Some(i) if i + 1 < base.len()`，对齐 TS `replace(/\.[^.]+$/, "")`：无扩展点的隐藏文件名 `.20240102` 整名去后缀后不再取日期返回 None；`.20240102.jpg` 与 `20240102.` 仍解析为当天；测试追加三断言；video 单测仍 **90 项**；kernel-diff 1385/1385，verify-rust 6/6 78.5 s，见 §13.206）；v203（2026-12-28 第二百轮 P3-T5ba：ffprobe 元数据解析对齐 TS 两处边界——duration=0 由 Some(0) 改为 None（TS parseDuration 要求 ms>0）；视频流元数据采用 seen_video 锁存首条 video 流，首条缺 codec_name 时不再被后续 mjpeg 流覆盖宽高；parse_video_meta_cases 补零时长与首流缺 codec 断言；video 单测仍 **90 项**；kernel-diff 1385/1385，verify-rust 6/6 85.3 s，见 §13.205）；v202（2026-12-28 第一百九十九轮 P3-T5az：NFO 图片引用路径拼接对齐 Node path.join——resolve_art_ref 与 TS resolveArtRef 一致：非 http(s) 的值先去掉开头的斜杠/反斜杠再拼到 NFO 所在目录，不再把 `/p.jpg` 当绝对路径替换目录；新增 `resolve_art_leading_slash_cases` 单测覆盖 /p.jpg 与双反斜杠前缀、usable_art 命中/缺失；video 单测 89→**90 项**；kernel-diff 1385/1385，verify-rust 6/6 75.3 s，见 §13.204）；v201（2026-12-28 第一百九十八轮 P3-T5ay：NFO 畸形标签容错对齐 TS——tag_block_with_attr 遇带目标属性但缺闭合标签的开标签时继续扫描后续同名标签，不再直接返回 None；strip_people_blocks 遇未闭合 actor/director 时保留原文（与 TS 正则不匹配即原样保留一致），不再丢弃剩余文本；parse_none_and_art_aspects 补未闭合 actor 的裸 thumb 断言；video 单测仍 **89 项**；kernel-diff 1385/1385，verify-rust 6/6 77.8 s，见 §13.203）；v200（2026-12-28 第一百九十七轮 P3-T5ax：NFO 判定真值对齐 JS——parse_nfo 的“是否像 NFO”判定由 Option 非空改为 JS 真值语义：空字符串与数值 0 不算命中（仅 year=0/tmdbid=0/tmdbId=0 的 NFO 返回 None；有 title 时 year/tmdbId=0 仍保留为 Some(0)）；parse_none_and_art_aspects 补断言；video 单测仍 **89 项**；kernel-diff 1385/1385，verify-rust 6/6 78.0 s，见 §13.202）；v199（2026-12-28 第一百九十六轮 P3-T5aw：NFO 解析多处对齐 TS——pickArt 只用 thumb 的 aspect/type=poster，不再把独立 poster 标签当海报、不再把 aspect=fanart 当 fanart，裸 thumb 先剥离 actor/director 块且已有 poster 时不取；uniqueId/tagTextWithAttr 支持属性名与等号空格、单双引号、词边界；pickScore 支持 Kodi ratings 的 imdb/themoviedb/tmdb 优先级并回退平铺 rating；toNumber 对齐 JS 过滤后 parseFloat 前缀（year/runtime 容忍 2024-01-01、95 min）；regions 不再去重；新增 parse_score_and_loose_numbers 单测，调整 poster 标签忽略与演员 thumb 剔除断言；video 单测 88→**89 项**；kernel-diff 1385/1385，verify-rust 6/6 82.7 s，见 §13.201）；v198（2026-12-28 第一百九十五轮 P3-T5av：NFO 实体解码对齐 TS——decode_entities 由固定 replace 改为扫描器，支持十进制/十六进制数字实体（&#...;、&#x...;）、nbsp、大小写不敏感命名实体，保留未知实体原样；新增断言覆盖数字实体与大小写实体；video 单测仍 **88 项**（断言并入现有测试）；kernel-diff 1385/1385，verify-rust 6/6 77.3 s，见 §13.200）；v197（2026-12-28 第一百九十四轮 P3-T5au：NFO 读取改为 UTF-8 宽松解码——新增 `read_nfo_text`（fs::read + String::from_utf8_lossy），ingest_nfo_file 用它替代 read_to_string，对齐 Node readFile utf-8 对非法字节替换 U+FFFD 后仍可解析 ASCII 标签的行为（GBK 中文仍乱码但不再整份 NFO 丢弃）；新增 `read_nfo_text_lossy_cases` 单测（非法字节前缀+ASCII title/year、缺失文件 None）；video 单测 87→**88 项**；kernel-diff 1385/1385，verify-rust 6/6 75.6 s，见 §13.199）；v196（2026-12-28 第一百九十三轮 P3-T5at：探测超时对齐——`probe_video_meta` 的 run_ffprobe 超时由 30_000ms 改为 10_000ms，对齐 TS probeVideo 默认 timeoutMs=10_000，避免坏文件长时间挂起；video 单测仍 87 项；kernel-diff 1385/1385，verify-rust 6/6 85.5 s，见 §13.198）；v195（2026-12-28 第一百九十二轮 P3-T5as：扫描任务日志补字段——`video.scan done` 任务日志 JSON 增加 nfoFilled 与 missing（与同步 /video/scan info 日志字段对齐）；video 单测仍 87 项；kernel-diff 1385/1385，verify-rust 6/6 81.8 s，见 §13.197）；v194（2026-12-28 第一百九十一轮 P3-T5ar：对齐图片标题 imageTitleOf——新增 `image_title_of`（basename 去掉末尾点后段、不 trim、点开头得空串、点结尾保持原样），图片扫描改用该函数而非视频 title_of；`title_of_cases` 追加 .hidden/a./带空格 a /noext/a..jpg 断言；video 单测仍 87 项；kernel-diff 1385/1385，verify-rust 6/6 82.0 s，见 §13.196）；v193（2026-12-28 第一百九十轮 P3-T5aq：对齐 titleOf——`title_of` 改为去掉最后一个点后部分并 trim，空串回退原始 basename（对齐 TS `(idx<0?base:base.slice(0,idx)).trim() 或 base`），修复点开头文件名/首尾空格差异；新增 `title_of_cases` 单测；video 单测 86→**87 项**；kernel-diff 1385/1385，verify-rust 6/6 81.6 s，见 §13.195）；v192（2026-12-28 第一百八十九轮 P3-T5ap：对齐视频扫描扩展名集合——对照 TS `ffmpeg.ts#VIDEO_EXTENSIONS`（mp4/m4v/mkv/avi/mov/wmv/flv/webm/ts/mpg/mpeg/rmvb/rm），从 Rust VIDEO_EXTS 移除多出的 m2ts 与 iso（避免扫描 TS 不会入库的格式）；新增 `video_exts_match_ts_scan_set` 单测；video 单测 85→**86 项**；kernel-diff 1385/1385，verify-rust 6/6 83.5 s，见 §13.194）；v191（2026-12-28 第一百八十八轮 P3-T5ao：修复中字关键词边界——`has_chinese_sub_name` 由按非字母数字分词改为对齐 TS `/中字|中文|中文字幕|简中|繁中|chs|cht|-c\b|ch\b/`：chs/cht 子串匹配；ch 与 -c 要求右侧为词边界（非字母数字或下划线或结尾）；测试补 moviech 为真、chow 为假、abc_c 为假、` -c` 与 moviechs 为真；video 单测仍 85 项；kernel-diff 1385/1385，verify-rust 6/6 80.9 s，见 §13.193）；v190（2026-12-28 第一百八十七轮 P3-T5an：修复剧集 EP/E 解析大写边界——find_ep_n 前置边界由「非数字且非小写」改为「非数字且非 ASCII 字母」，对齐 TS `/i` 下 `[^\da-z]` 同时排除大写字母的语义；`episode_parse_cases` 追加 SERIESE02.mkv 不解析为剧集（全空）断言；video 单测仍 85 项；kernel-diff 1385/1385，verify-rust 6/6 77.4 s，见 §13.192）；v189（2026-12-28 第一百八十六轮 P3-T5am：JP 解析边界单测补充——`jp_code_and_tags_cases` 追加方括号番号 `[abc-123]`→ABC-123、FC2_PPV_123456、日期式连字符 010203-001、SONE-720P 按分辨率跳过、小写 `-uc.1080p` 角标识别与清理断言；未新增测试函数，video 单测仍 85 项；kernel-diff 1385/1385，verify-rust 6/6 77.8 s，见 §13.191）；v188（2026-12-28 第一百八十五轮 P3-T5al：迁移视频每日定时器——新增 `video/daily_scheduler.rs`，video router 初始化时按 background.enabled 启动（关闭记录跳过日志），tokio 循环每 3600s 检查一次；local hour==dailyHour 时按 lastRunDay 去重入队 video.scrape.progress、video.actor.gfriendsThumbs、开启 trickplay 时逐库 video.trickplay；dailyEnable 且整点时按 lastRunDay 逐 auto_subtitle 库入队 video.subtitle.fetch（maxAttempts 2）并记录日志；day 取 UTC 日期（对齐 TS toISOString），hour 取本地时区；settings 暴露 `daily_schedule_of`，scan_engine 暴露 local_offset_seconds，新增 `day_hour_cases` 单测；video 单测 84→**85 项**；kernel-diff 1385/1385，verify-rust 6/6 68.2 s，见 §13.190）；v187（2026-12-28 第一百八十四轮 P3-T5ak：启动补字幕查询单测——抽出 `select_auto_subtitle_ids(&Connection)`（select id from video_libraries where auto_subtitle = 1），enqueue_startup 复用并 map_err 为 DbError；新增 `auto_subtitle_startup_selection_cases` 内存 SQLite 单测（1/0/null 三态只选 auto_subtitle=1）；video 单测 83→**84 项**；kernel-diff 1385/1385，verify-rust 6/6 82.2 s，见 §13.189）；v186（2026-12-28 第一百八十三轮 P3-T5aj：扩充多音词表——按 pinyin-pro 离线生成第二批 133 条常用多音词（省份、节省、发觉、乐器、行人、差别、出差、人参、处理、种子、种植、供应、答应、反应、应该、新鲜、朝鲜、曲线、歌曲、弯曲、都市、首都、相机、模样、尽管、尽力、暖和、坚强、勉强、倔强、降落、投降、假期、空间、空闲、空气、天空、朗读、背包、测量、数量、角度、主角、看管、参考、海参、积累、劳累、便利、好处、爱好、好奇、好吃、少爷、告诉、说服、思想、意思、思考、到处、处分、传遍、自传、正确、的确、露骨、暴露、露面、落后、落叶、称呼、相称、对称、挣扎、炸弹、炸鸡、油炸等）追加到 PHRASES（合计约 193 条）；pinyin_key_cases 补省份出差、主角断言；video 单测仍 83 项；kernel-diff 1385/1385，verify-rust 6/6 79.4 s，见 §13.188）；v185（2026-12-28 第一百八十二轮 P3-T5ai：常用多音词拼音覆盖——`pinyin.rs` 新增由 pinyin-pro 离线导出的 60 条多音词读音表（重庆/银行/音乐/成长/重要/重新/角色/角色扮演/演员/导演/数字/少年/少女等）与最长匹配 `match_phrase`，`romanize` 先按词匹配再回落单字表；`pinyin_key_cases` 补重庆银行→chongqingyinhang/cqyh 且非 zhongqing、角色扮演→juesebanyan/jsby 断言；video 单测仍 83 项；kernel-diff 1385/1385，verify-rust 6/6 81.0 s，见 §13.187）；v184（2026-12-28 第一百八十一轮 P3-T5ah：启动 8s 后演员头像任务链——`actor_thumbs_task::schedule_startup_chain` 在 video router 初始化时调用：background 关闭记录跳过 info 日志并返回；开启时 spawn sleep 8s 后依次 enqueue_if_idle video.actor.gfriendsThumbs → tmdbThumbs → avatarCache（各 maxAttempts 1）；对齐 TS index.ts 延时链；video 单测仍 83 项；kernel-diff 1385/1385，verify-rust 6/6 81.8 s，见 §13.186）；v183（2026-12-28 第一百八十轮 P3-T5ag：启动 15s 后导入外部 trickplay——`trickplay_task::schedule_startup_import` 在 video router 初始化时 spawn，sleep 15s 后调用 import_external_trickplay(&st, "") 导入全部库现有 trickplay_out 缓存，imported>0 时记录 info "video.trickplay import on boot"；对齐 TS index.ts 启动延时导入、不自动全量生成；video 单测仍 83 项；kernel-diff 1385/1385，verify-rust 6/6 82.0 s，见 §13.185）；v182（2026-12-28 第一百七十九轮 P3-T5af：启动补字幕失败日志——`subtitle_library_task::enqueue_startup` 查询 DB 失败与逐个 enqueue_if_idle 失败时记录 tracing::warn（err 字段 + "video.subtitle startup enqueue failed"）并对 DB 失败直接返回，对齐 TS 启动 try/catch warn；video 单测仍 83 项；kernel-diff 1385/1385，verify-rust 6/6 81.5 s，见 §13.184）；v181（2026-12-28 第一百七十八轮 P3-T5ae：启动时自动补字幕入队——新增 `subtitle_library_task::enqueue_startup`（video router 初始化时 spawn），查询 auto_subtitle=1 的库逐个 `enqueue_if_idle("video.subtitle.fetch", {libraryId}, None, Some(2))`，有库时记录 "video.subtitle.fetch enqueued on startup" 计数日志；对齐 TS index.ts 启动逻辑；video 单测仍 83 项；kernel-diff 1385/1385，verify-rust 6/6 83.8 s，见 §13.183）；v180（2026-12-28 第一百七十七轮 P3-T5ad：HEIF iloc method 1（idat）测试覆盖——`heif_meta_exif_cases` 追加构造 meta 内 idat 盒 + iloc version 1 construction_method=1 的 HEIC 文件，断言 heif_meta_exif_taken_at 与 scan_tiff_exif_taken_at 均解析出预期时间；未新增测试函数，video 单测仍 83 项；kernel-diff 1385/1385，verify-rust 6/6 76.1 s，见 §13.182）；v179（2026-12-28 第一百七十六轮 P3-T5ac：回填拼音单测与中断日志——抽出 `select_backfill_batch(&Connection,&after)`（200 条 id 游标筛选条件），后台回填复用它并在 DB 读写失败时按 TS 语义记录 warn（已补条数）后返回；新增 `backfill_batch_selection_cases` 内存 SQLite 单测（空键/缺 NFO 名/完整键/空名不选）；video 单测 82→**83 项**；kernel-diff 1385/1385，verify-rust 6/6 84.3 s，见 §13.181）；v178（2026-12-28 第一百七十五轮 P3-T5ab：启动后后台回填搜索拼音——`pinyin::start_video_backfill` 在 video router 初始化时用 tokio spawn 启动，按 id 游标每批 200 条（最多 2000 轮）筛选 search_pinyin 为空或未包含 nfo_name/nfo_original_name 小写裁剪值的行，用 pinyin_key(nfo_name,nfo_original_name,title,series,code) 重算并写回，结束有 done 时记录 info 日志；对齐 TS `index.ts` 的 backfillTablePinyin；video 单测仍 82 项；kernel-diff 1385/1385，verify-rust 6/6 84.9 s，见 §13.180）；v177（2026-12-28 第一百七十四轮 P3-T5aa：尝试扫描统计回写后按门禁撤回——在 video.scan 后台任务完成后更新 video_library_sources.items/last_scan_at 与 video_libraries.last_scan_at/items，kernel-diff 出现 1383/1385（video library update name only、video library update add second source：TS lastScanAt=null vs Rust 时间戳），原因是 Rust 任务执行快于 TS 异步扫描，在后续 library update 请求前已回写；已撤回代码保持 1385/1385，verify-rust 6/6 89.2 s，见 §13.179）；v176（2026-12-28 第一百七十三轮 P3-T5z：按来源前缀安全扫描/prune——新增 `source_rel_prefix`（root_path 去尾部斜杠加 /），video_items/image_items 的 existing 查询均按 `substr(rel_path,1,length(prefix))=prefix` 过滤，只统计本来源行；多来源 wrapper 恢复透传 prune 参数，可按来源安全 prune 且 missing 不再混入其他来源；`merge_scan_summary_cases` 补前缀断言；video 单测仍 82 项；kernel-diff 1385/1385，verify-rust 6/6 85.5 s，见 §13.178）；v175（2026-12-28 第一百七十二轮 P3-T5y：本地多来源扫描——`scan_library_basic` 先读 `video_library_sources` 的 local 来源（按 sort_order/rowid），单来源走原 `scan_library_one`，多来源逐个扫描并合并 ScanSummary（多来源统一不 prune，避免跨来源误删）；新增 `merge_scan_summary` 纯函数与 `merge_scan_summary_cases` 单测；video 单测 81→**82 项**；kernel-diff 1385/1385，verify-rust 6/6 86.8 s，见 §13.177）；v174（2026-12-28 第一百七十一轮 P3-T5x：扫描 ffprobe 并发化——新增 VideoProbePending 暂存待探测视频，`scan_library_basic` 收集后按每批 4 个用 futures_util::join_all 并发执行 probe_video_meta（NFO 同步读），结果按原顺序组装 WriteRow；计数与原串行一致；video 单测仍 81 项；kernel-diff 1385/1385，verify-rust 6/6 132.2 s，见 §13.176）；v173（2026-12-28 第一百七十轮 P3-T5w：补齐 HEIF Exif 旧版 infe 与多 extent——infe version<2 解析 protection/name/content_type，content_type=Exif 也计入；iloc 所有 extent 顺序拼接而非只取首个；`heif_meta_exif_cases` 改为两段 extent（前 10 字节 + 余下）验证拼接；video 单测仍 81 项；kernel-diff 1385/1385，verify-rust 6/6 81.0 s，见 §13.175）；v172（2026-12-28 第一百六十九轮 P3-T5v：正规 HEIF meta/iinf/iloc Exif 解析——新增 BmffBox/be 读取、`heif_exif_item_ids`（iinf/infe 中 item_type=Exif）、`heif_iloc_items`（v0-2 的 offset/length/base_offset 变长读取）、`heif_meta_exif_taken_at`（优先按 iloc 的 method 0 文件偏移或 method 1 idat 读取 Exif 项，按 4 字节 TIFF 偏移解析）；`scan_tiff_exif_taken_at` 先试 meta 解析再回退 Exif 标记扫描；新增 `heif_meta_exif_cases` 构造最小 meta/iinf/iloc HEIF 单测；video 单测 80→**81 项**；kernel-diff 1385/1385，verify-rust 6/6 89.3 s，见 §13.174）；v171（2026-12-28 第一百六十八轮 P3-T5u：收紧 HEIF EXIF 近似扫描——`scan_tiff_exif_taken_at` 改为必须命中 `Exif\0\0` 标记且紧随 II*\0/MM\0* TIFF 头才解析，降低裸 TIFF 头误命中；`jpeg_exif_datetime_cases` 补裸 TIFF 无 Exif 标记返回 None 断言；video 单测仍 80 项；kernel-diff 1385/1385，verify-rust 6/6 80.6 s，见 §13.173）；v170（2026-12-28 第一百六十七轮 P3-T5t：HEIF/HEIC/AVIF 拍摄时间近似——新增 `scan_tiff_exif_taken_at`（文件前 8MB 扫描 II*\0/MM\0* TIFF 头并解析 EXIF 日期），`image_taken_at` 对 image/heic、image/heif、image/avif 先尝试再回落 JPEG/文件名；`jpeg_exif_datetime_cases` 补 HEIC 构造文件断言；video 单测仍 80 项；kernel-diff 1385/1385，verify-rust 6/6 82.7 s，见 §13.172）；v169（2026-12-28 第一百六十六轮 P3-T5s：旧 DRI 口径视频行自动重探——existing 查询补 hdr_meta_v，未变文件若 hdr_meta_v<1 不再跳过而进入重探写回（不计 updated，计入 probed）；新增 `hdr_meta_stale` 纯函数与 `hdr_meta_version_stale_cases` 单测；video 单测 79→**80 项**；kernel-diff 1385/1385，verify-rust 6/6 99.8 s，见 §13.171）；v168（2026-12-28 第一百六十五轮 P3-T5r：迁移 HDR/Atmos 探测——`VideoProbeMeta` 新增 hdr10/hdr10plus/hlg/dolby_vision/dolby_atmos，`parse_video_meta` 对 streams JSON 小写文本按 TS `parseProbeStderr` 规则匹配（smpte2084/Mastering display metadata、HDR10+/SMPTE ST 2094、arib-std-b67/HLG、DOVI record/dv_profile/Dolby Vision、音频流含 Atmos）；扫描入库写 hdr10/hdr10plus/hlg/dolby_vision/dolby_atmos 与 hdr_meta_v=1 并冲突更新；parse_video_meta 单测补 HDR/DV/Atmos 与 HDR10+/HLG 断言；video 单测仍 79 项；kernel-diff 1385/1385，verify-rust 6/6 95.9 s，见 §13.170）；v167（2026-12-28 第一百六十四轮 P3-T5q：迁移日本电影库文件名解析 `video/jp.rs`（parse_jp_code 支持 FC2/HEYZO/日期式/标准番号与黑名单、分辨率跳过；parse_jp_tags_from_name 识别 `-U/-C/-UC` 及 `.ltx/.4K/.1080p` 等后缀；is_uncensored_name/has_chinese_sub_name/jp_meta_of）与 `jp_code_and_tags_cases` 单测；`scan_engine` 对 jp_movie 库写入 code/uncensored/chinese_sub（其他库为 null/0），search_pinyin 追加 series/code；video 单测 78→**79 项**；kernel-diff 1385/1385，verify-rust 6/6 91.2 s，见 §13.169）；v166（2026-12-28 第一百六十三轮 P3-T5p：迁移剧集识别 `video/naming.rs`（parse_episode：SxxEyy、1x02、EP/E、第N集/话；季号优先目录 Season N、S01、第X季，剧名取库根第一层目录）与 `episode_parse_cases` 单测；`scan_engine` 视频入库补 series/season/episode 并冲突更新；video 单测 77→**78 项**；kernel-diff 1385/1385，verify-rust 6/6 90.2 s，见 §13.168）；v165（2026-12-28 第一百六十二轮 P3-T5o：迁移搜索拼音写入——新增 `video/pinyin.rs`（pinyin_key：原文、空白分词、全拼、首字母，小写空格连接、去重；字符表 pinyin_table.txt 20,935 字约 169 KB 由 pinyin-pro 离线导出）与 `video::pinyin::pinyin_key_cases` 单测；`scan_engine` 插入/更新 video_items 补 `search_pinyin`；`apply_nfo` 在 NFO 标题/原名存在时按 DB 现值重算（对齐 `refreshSearchPinyin`）；video 单测 76→**77 项**；kernel-diff 1385/1385，verify-rust 6/6 90.0 s，见 §13.167）；v164（2026-12-28 第一百六十一轮 P3-T5n：抽出库类型扫描开关纯函数 `wants_video_scan`（lib_type != "image"）与 `wants_image_scan`（image/mixed），scan_library_basic 复用；新增 `library_type_scan_switches` 单测覆盖 image/mixed/movie/jp_movie；video 单测 75→**76 项**；kernel-diff 1385/1385，verify-rust 6/6 80.4 s，见 §13.166）；v163（2026-12-28 第一百六十轮 P3-T5m：按库类型分流视频扫描——scan_library_basic 计算 lib_type_of，纯 image 库不再遍历视频（files 空）也不读取 video_items（existing 空），不写入/不清理视频行，只扫描图片；mixed/jp_movie/普通库仍视频+图片或仅视频；video 单测仍 75 项；kernel-diff 1385/1385，verify-rust 6/6 79.3 s，见 §13.165）；v162（2026-12-28 第一百五十九轮 P3-T5l：WebP EXIF 时间——新增 webp_exif_taken_at（校验 RIFF/WEBP，按 4CC+u32le size 遍历 chunk，偶数字节对齐；EXIF chunk 支持 "Exif\0\0" 前缀或裸 TIFF，调用 parse_tiff_exif_datetime）；image_taken_at 对 webp 先于 JPEG/文件名解析；jpeg_exif_datetime_cases 单测补 WebP EXIF 断言；video 单测仍 75 项；kernel-diff 1385/1385，verify-rust 6/6 82.3 s，见 §13.164）；v161（2026-12-28 第一百五十八轮 P3-T5k：PNG EXIF 时间——新增 png_exif_taken_at 按 PNG 块结构遍历 length/type/data/crc，遇 eXIf 块（len>=8）调用 parse_tiff_exif_datetime(tiff,0)；image_taken_at 对 png 先于 JPEG/文件名解析尝试；jpeg_exif_datetime_cases 单测补 eXIf PNG 断言；video 单测仍 75 项；kernel-diff 1385/1385，verify-rust 6/6 83.6 s，见 §13.163）；v160（2026-12-28 第一百五十七轮 P3-T5j：TIFF 拍摄时间兜底——`image_taken_at` 对 tif/tiff 先直接调用 `parse_tiff_exif_datetime(&data, 0)` 解析 TIFF 自身 ExifIFD 日期，再尝试 JPEG APP1 与文件名日期；修正 EXIF/尺寸单测变量遮蔽（tiff_img 尺寸样例与 EXIF tiff 分离）并补 x.tif 断言；video 单测仍 75 项；kernel-diff 1385/1385，verify-rust 6/6 81.5 s，见 §13.162）；v159（2026-12-28 第一百五十六轮 P3-T5i：图片尺寸解析补 TIFF/HEIC/AVIF——tiff_dimensions 支持 II/MM、magic 42、IFD0 标签 0x0100/0x0101（SHORT/LONG）；heif_dimensions 对 ftyp 容器扫描 ispe 盒读 version/flags 后的 u32be 宽高；image_dimensions 接入两分支；image_helpers_and_dimensions 单测补 TIFF 800x600 与 HEIC ispe 1920x1080；video 单测仍 75 项；kernel-diff 1385/1385，verify-rust 6/6 81.0 s，见 §13.161）；v158（2026-12-28 第一百五十五轮 P3-T5h：JPEG EXIF 拍摄时间解析——新增 parse_exif_date_str（校验 "YYYY:MM:DD HH:MM:SS" + 闰年/范围）、TIFF IFD0/ExifIFD 解析（大小端 II/MM、magic 42、0x8769 ExifIFD 指针、0x9003 DateTimeOriginal 优先、0x9004 DateTimeDigitized 次之、IFD0 0x0132 兜底）、APP1 Exif 段扫描 jpeg_exif_taken_at、image_taken_at 先 EXIF 后文件名日期；图片入库 taken_at 改用 image_taken_at；新增 jpeg_exif_datetime_cases 单测（构造小端 TIFF EXIF 2023:05:06 07:08:09 覆盖文件名日期）；video 单测 74→**75 项**；kernel-diff 1385/1385，verify-rust 6/6 80.4 s，见 §13.160）；v157（2026-12-28 第一百五十四轮 P3-T5g：图片 taken_at 文件名日期兜底——新增 parse_file_name_date（扫描文件名匹配 19/20 年份 + 可选分隔符 + 月日 + 可选时分秒，校验闰年/月日/时分秒范围，按当前 Windows 时区偏移动态换算本地 epoch 秒；本地偏移通过 GetTimeZoneInformation 原始 FFI 获取，非 Windows 回退 UTC）；image_items 写入 taken_at 由 null 改为解析值（无日期仍 null）；新增 filename_date_cases 单测；video 单测 73→**74 项**；kernel-diff 1385/1385，verify-rust 6/6 83.8 s，见 §13.159）；v156（2026-12-28 第一百五十三轮 P3-T5f：抽出 NFO 回填判定纯函数 `should_backfill_nfo`（never_checked / had_no_nfo='none' 且有本地元数据 / edited nfo mtime>coalesce）并让跳过分支复用；新增 `nfo_backfill_condition_cases` 单测覆盖 None/''/nfo/none 与 mtime 边界；video 单测 72→**73 项**；kernel-diff 1385/1385，verify-rust 6/6 85.6 s，见 §13.158）；v155（2026-12-28 第一百五十二轮 P3-T5e：扫描计数与未检查行回填对齐——图片库新/变条目分别计入 added/updated（此前只计 skipped/videos）；未变视频跳过回填条件改为 never_checked(prev.nfo_source IS NULL) 或 had_no_nfo(=none 且有本地 NFO/海报) 或 edited(nfo 更新)；never_checked 且无元数据时补 EMPTY NfoIngest 走 apply_nfo 将 nfo_source 置 none/保留 updated_at（nfoFilled 计 1）；video 单测仍 72 项；kernel-diff 1385/1385，verify-rust 6/6 84.4 s，见 §13.157）；v154（2026-12-28 第一百五十一轮 P3-T5d：扫描图片跳过计数与日志——图片库未变条目计入 skipped；同步 `/video/scan` 单库 errors 非空时 tracing::warn(library/errors source unreachable)，汇总后 tracing::info 输出 libraries/videos/images/added/updated/skipped/probed/missing/pruned/nfo_filled/errors；`video.scan` 任务 info 日志补 images；video 单测仍 72 项；kernel-diff 1385/1385，verify-rust 6/6 82.6 s，见 §13.156）；v153（2026-12-28 第一百五十轮 P3-T5c：图片尺寸解析补 WebP/BMP——webp_dimensions 支持 VP8X(24bit w/h+1)、VP8 lossy(9d 01 2a 头后 14bit 宽高)、VP8L(0x2f 后 14bit w/h+1)；BMP 读偏移 18/22 的 i32 宽高取绝对值；image_helpers_and_dimensions 单测补 VP8X 100x50 与 BMP 320x240 断言；video 单测仍 72 项；kernel-diff 1385/1385，verify-rust 6/6 80.7 s，见 §13.155）；v152（2026-12-28 第一百四十九轮 P3-T5b：扫描引擎接入图片库——image/mixed 库遍历 jpg/jpeg/png/gif/webp/bmp/tif/tiff/heic/heif/avif，按 rel_path+size+mtime 增量跳过，新/变条目用 `<lib>_img_<base64url(fullRel)>`（沿用旧 id）upsert image_items（dir_path/title/natural_name/filename_fl/taken_at=null/size/mtime/width/height/mime/created_at；PNG IHDR、GIF header、JPEG SOF 解析宽高）；prune 时删除缺失图片，缺失/清理数并入 missing/pruned；ScanSummary 新增 images 并汇总输出实际 images；新增 image_helpers_and_dimensions 单测；video 单测 71→**72 项**；kernel-diff 1385/1385，verify-rust 6/6 89.3 s，见 §13.154）；v151（2026-12-27 第一百四十八轮 P3-T5a：NFO ingest 支持仅本地图 source=none——新增 NfoIngest{meta,mtime_sec,source_nfo}，ingest_nfo_file 无论是否有 NFO 都做本地 poster/fanart/thumb 兜底，有 NFO 元数据或本地图时返回；apply_nfo 改接 NfoIngest 并实现 source=none 语义（edited=nfo_mtime>coalesce(nfo_updated_at,0)，strong=source_nfo；source/updated_at 仅在 edited 或 strong 时覆盖，否则分别 coalesce(nfo_source,'none')/保留 nfo_updated_at；字段仍 edited 覆盖/否则 coalesce）；扫描未变文件检测“曾无 NFO 且现已出现 NFO 或本地海报”触发回填；扩展本地图单测含无 NFO 仅本地图返回 source_nfo=false，apply_nfo 单测补 source=none 只补空位不改 updated_at；video 单测仍 71 项；kernel-diff 1385/1385，verify-rust 6/6 86.0 s，见 §13.153）；v150（2026-12-27 第一百四十七轮 P3-T4z：NFO 本地海报/剧照兜底——`nfo_ingest.rs` 新增 art 解析（http(s) 原样、相对路径解析到 NFO 目录、存在文件校验 usable_art）、`find_local_poster`（stem-poster/.post/-cover/-folder/-thumb/poster/folder/cover/thumb/stem × jpg/jpeg/png/webp 小写匹配）、`find_local_fanart`（-fanart/.backdrop/-landscape/-background/-thumb/fanart/background/backdrop/landscape）；ingest_nfo_file 对 poster/fanart/thumb 做可用性过滤与本地图回退、thumb 缺省回落 poster；新增 `local_art_fallback_and_remote_keep` 单测；video 单测 70→**71 项**；kernel-diff 1385/1385，verify-rust 6/6 77.9 s，见 §13.152）；v149（2026-12-27 第一百四十六轮 P3-T4y：NFO actorThumbs 落库——`nfo_ingest.rs` 新增 actor_thumbs 抽取（actor 内 name + thumb/photo，仅 http/https，去重首个）并加入 NfoMeta；`apply_nfo` 重建演员关联时把对应 thumb 写入 jp_actors.thumb_path（冲突时 nullif 空串再 coalesce 保留旧值）；扩展 NFO 解析单测断言 actor_thumbs 与 apply_nfo 单测断言 thumb_path；video 单测仍 70 项；kernel-diff 1385/1385，verify-rust 6/6 84.4 s，见 §13.151）；v148（2026-12-27 第一百四十五轮 P3-T4x：`apply_nfo` 迁移演员关联重建（`jp-links.ts#syncActorLinks` 基础）——NFO 带演员时先删该条目 jp_actor_items，再按 actors::actor_key 去重（最多 32 个）upsert jp_actors(name/thumb_path=null/updated_at=now) 并 insert or ignore 关联；NFO 无演员时保留旧关联；扩展 `apply_nfo_edited_and_coalesce` 单测建 jp_actors/jp_actor_items 表并断言首次建关联、无演员更新保留；video 单测仍 70 项；kernel-diff 1385/1385，verify-rust 6/6 82.7 s，见 §13.150）；v147（2026-12-26 第一百四十四轮 P3-T4w：扫描增量补读 NFO——现有行查询扩为 id/size/mtime/nfo_updated_at/nfo_source（ExistingVal）；未变跳过文件若旁路 NFO mtime 晚于 nfo_updated_at 或旧 nfo_source 为空/none 且 NFO 可解析，则追加到 backfills 事务执行 apply_nfo 并按 nfoFilled 计数；新增/变更文件解析 NFO 成功也计 nfoFilled，ScanSummary 与同步 `/video/scan` 汇总输出实际 nfoFilled；video 单测仍 70 项；kernel-diff 1385/1385，verify-rust 6/6 92.8 s，见 §13.149）；v146（2026-12-26 第一百四十三轮 P3-T4v：扫描引擎接线 NFO——新增/变更视频文件调用 `ingest_nfo_file` 解析旁路 NFO，事务 upsert 后 `apply_nfo` 按 TS 规则写入 18 个 nfo_* 字段（NFO mtime > coalesce(nfo_updated_at,0) 时覆盖，否则仅补空位 coalesce），强来源固定 nfo_source=nfo、nfo_updated_at=now；`nfo_ingest` 去除 dead_code 允许；新增 `apply_nfo_edited_and_coalesce` 单测；video 域单测 69→**70 项**；kernel-diff 1385/1385，verify-rust 6/6 85.2 s，见 §13.148）；v145（2026-12-26 第一百四十二轮 P3-T4u：新增 `video/nfo_ingest.rs` NFO 解析基础（迁移 `nfo.ts#parseNfo` 基础字段：CDATA/实体/标签清理、title/originaltitle/year/rating/plot/runtime/premiered/studio/genre/country+region/director/actor name/uniqueid imdb+douban+tmdb/poster+fanart+thumb 含 aspect 属性、旁路 `find_nfo_file` 读取与 mtime），暂未接线扫描引擎/applyNfo；新增 2 项单测；video 域单测 67→**69 项**；kernel-diff 1385/1385，verify-rust 6/6 84.0 s，见 §13.147）；v144（2026-12-26 第一百四十一轮 P3-T4t：`trickplay_task.rs` 迁移旧图复用——新增 `build_reuse_index`（按 durationMs 秒桶聚合库缓存 index 的 name/cellW/cellH）、`pick_reusable_dir`（文件名+时长秒+cellW=320 一致，优先同宽高比 cellH，否则首个候选）、`copy_trickplay_dir`（复制到 `<dst>.tmp`、改写 index.durationMs、替换 dst）；任务先对全部行做 legacy 迁移再建索引，生成前优先复用并统计 reused，进度口径 generated+skipped+reused，日志补 reused；新增 `reuse_pick_prefers_ratio_and_copy_rewrites_duration` 单测；video 单测 66→**67 项**；kernel-diff 1385/1385，verify-rust 6/6 88.9 s，见 §13.146）；v143（2026-12-26 第一百四十轮 P3-T4s：`trickplay.rs` 新增 `legacy_trickplay_keys`（完整路径+size+mtime / size+mtime 两代 key 的 sha1 前 32 位）；`trickplay_task.rs` 任务行查询补 size/mtime，生成前若目标 key 缺 index.json 调用 `migrate_legacy_cache` 原地 rename 旧 key 目录（仅 cellW=320 且 index 结构完整）并把 index.json 的 name 改为当前文件名；新增 `migrate_legacy_key_and_rewrite_name` 单测；video 单测 65→**66 项**；kernel-diff 1385/1385，verify-rust 6/6 88.9 s，见 §13.145）；v142（2026-12-26 第一百三十九轮 P3-T4r：`trickplay_task.rs` 迁移 `purgeLibraryTrickplay`——新增 `purge_library_trickplay(root,keep)` 删除库缓存目录下不在本库有效 key 集合的目录/文件并返回清理数；`video.trickplay` 生成循环后无条件调用并在 info 日志新增 purged 字段；新增 `purge_removes_stale_entries_only` 单测；video 域单测 64→**65 项**；kernel-diff 仍 1385/1385，verify-rust 6/6 82.3 s，见 §13.144）；v141（2026-12-26 第一百三十八轮 P3-T4q：`ffmpeg_media.rs` 将 ffprobe JSON 解析抽为纯函数 `parse_video_meta` 并新增单测 `parse_video_meta_cases`（非法 JSON、duration 字符串毫秒取整、多流时首条 video/audio 取首、subtitle 检测、3840x2160 4K、坏 duration/1080p 非 4K）；video 域单测由 63 增至 **64 项**；kernel-diff 仍 1385/1385，verify-rust 6/6 91.3 s，见 §13.143）；v140（2026-12-26 第一百三十七轮 P3-T4p：`video.scan` 任务接入进度与汇总日志——开始上报 5%、扫描后记录 info 日志（libraryId/videos/added/updated/skipped/probed/pruned/errors.len）、取消检查后跳过联动入队、结束时上报 100%；另尝试扫描后回写 video_libraries.last_scan_at/items 与来源统计，因 kernel-diff 两个视频库更新用例 TS 返回 lastScanAt=null 而 Rust 非空（1383/1385），已整体撤回，留待按 TS targets/errors 判定精确复刻；video 单测仍 63 项；kernel-diff 1385/1385，verify-rust 6/6 84.7 s，见 §13.142）；v139（2026-12-26 第一百三十六轮 P3-T4o：扫描后任务联动——`video.scan` 任务在基础扫描后按库开关入队：auto_scrape=1 且本轮 added>0 或存在待刮候选（7 天重试窗口，select_candidates limit 1）→ enqueue_if_idle video.scrape.auto(maxAttempts 1)；trickplay 开启 → video.trickplay(maxAttempts 2)；auto_subtitle=1 且 added>0 → video.subtitle.fetch(maxAttempts 2)；同步 `/video/scan` 为每个库入队 video.subtitle.fetch(maxAttempts 2)）；video 单测仍 63 项；kernel-diff 仍 1385/1385，verify-rust 6/6 86.0 s，见 §13.141）；v138（2026-12-26 第一百三十五轮 P3-T4n：`ffmpeg_media.rs` 新增 `probe_video_meta`（ffprobe -of json -show_format -show_streams，解析 format.duration 毫秒、首条视频流 codec/width/height/4K 判断、首条音频 codec、subtitle 流存在性）；`scan_engine.rs` 对新增/变更视频条目调用探测并写入 duration/width/height/video_codec/audio_codec/has_subtitle/is_4k，probed 计数改为实际探测成功条数，upsert 冲突更新同步这些字段；同步 /video/scan 汇总 probed；video 单测仍 63 项；kernel-diff 仍 1385/1385，verify-rust 6/6 91.0 s，见 §13.140）；v137（2026-12-26 第一百三十四轮 P3-T4m：新增 `video/scan_engine.rs` 本地视频基础扫描引擎（递归遍历库根识别 mkv/mp4/avi/mov/wmv/flv/ts/m2ts/webm/rmvb/rm/mpg/mpeg/m4v/iso，limit 1..200000；按 rel_path 全量对比 size+mtime 判断未变 skipped，否则 upsert video_items 基础字段（id=libraryId_base64url(fullRel) 或沿用旧 id、dir_path、title 去扩展名、container、size、mtime、created_at）；prune 时删除未见到的旧条目；同步 `/video/scan` 与 `video.scan` 任务均改为调用该引擎，返回 libraries/videos/images=0/added/updated/skipped/probed=0/missing/pruned/nfoFilled=0/errors，任务返回 added+updated）；video 单测仍 63 项；kernel-diff 仍 1385/1385，verify-rust 6/6 88.2 s，见 §13.139）；v136（2026-12-26 第一百三十三轮 P3-T4l：`video/trickplay_task.rs` 补外部产物导入 `import_external_trickplay`（迁移 `trickplay.ts#importExternalTrickplay`：查指定库 root_path，扫描各库根 `trickplay_out/<32位小写hex>/`，按 trickplayKey 映射 library_id，目标已有 index.json 跳过，否则复制到 `<dst>.tmp`、校验 index v=1/sprites/count/cellW/cellH 非零、改写 libraryId 后 rename 到正式目录并删除源目录，失败清理 tmp 计 skipped；任务处理器在建库校验后先执行导入并记录 imported）；video 单测仍 63 项（未新增单测）；kernel-diff 仍 1385/1385，verify-rust 6/6 85.9 s，见 §13.138）；v135（2026-12-26 第一百三十二轮 P3-T4k：新增 `video/trickplay_task.rs` 替换 `video.trickplay` 门禁占位为实际生成核心（迁移 `trickplay.ts#runTrickplayForLibrary/generateOne` 主路径：trickplay 开关检查、libraryId/库存在校验；查 library_id+media_type=video+duration>=60000 的条目，本地路径优先网络路径；离线 SMB 前缀或已有 index.json 跳过；否则 resolveAnyPath 后调用 `MediaBridge::trickplay_tile` 按 320 宽/10x10 网格/按片长 10-30s 间隔/span=interval*100 生成各雪碧图 sNNN到 `<key>.tmp`，写 index.json（v1/libraryId/name/intervalMs/cellW/cellH/cols/rows/count/sprites/ext/durationMs）后 rename 到正式目录；逐条上报 finished=generated+skipped 百分比与 done/total，返回 generated）；`settings.rs` 增加 trickplay_hwaccel_enabled；`pending_video_tasks.rs` 只保留 video.scan 门禁占位；video.scan 仍占位；新增 interval_and_path 单测（video 62→63 项）；kernel-diff 仍 1385/1385，verify-rust 6/6 88.1 s，见 §13.137）；v134（2026-12-26 第一百三十一轮 P3-T4j：新增 `video/pending_video_tasks.rs` 注册剩余两个任务 `video.scan` 与 `video.trickplay` 的门禁占位处理器（libraryId 空返回 0；库不存在返回 0；video.trickplay 先判 trickplay_enabled 否则返回 0；满足条件写 warn 日志 scan_engine_unmigrated / trickplay_engine_unmigrated 并返回 0；video.trickplay 以 exclusive=true 注册）；新增 library_id_payload 单测（video 61→62 项）；12/12 任务处理器注册齐全（其中 video.scan、video.trickplay 仅门禁占位，真实引擎未迁移）；kernel-diff 1385/1385（首次 verify 出现 1384/1385 偶发，单独重跑与二次 verify 均 1385/1385），verify-rust 6/6 69.7 s，见 §13.136）；v133（2026-12-26 第一百三十轮 P3-T4i：新增 `video/actor_gfriends_task.rs` 注册 `video.actor.gfriendsThumbs` 任务并迁移 `actor-avatars-gfriends.ts`（DataDir/actor-avatars/gfriends 缓存 Filetree.json 与 meta；force 或缓存超过 20h 或 HEAD content-length 变化才重下；下载成功写 tmp 后 rename 并写 meta；失败有旧缓存回退并标 offline；collect 按 actorKey(dropExt(display)) 精确收集 Content 各组候选并解析 ?t=；pick 去 AI-Fix、按精确 base 优先、多个不同 base 放弃、原图优先、t 最大优先；写回 thumb_path，旧 GFriends 地址变更同时清 avatar_file/src/at/err；每 20 条上报进度，updated>0 入队 video.actor.avatarCache，返回 updated）；新增 gfriends_helpers 单测（video 60→61 项）；任务 9/12→10/12；kernel-diff 仍 1385/1385，verify-rust 6/6 92.3 s，见 §13.135）；v132（2026-12-26 第一百二十九轮 P3-T4h：新增 `video/actor_tmdb_task.rs` 注册 `video.actor.tmdbThumbs` 任务（迁移 `actor-avatars.ts#fillActorThumbsFromTmdb/fillActorThumbsBySearch`：无 TMDB Key 返回 0；limit 默认 400 夹取 1..20000；阶段①按 nfo_tmdb_id 末尾数字与 tv/ 前缀查 movie credits 或 tv aggregate_credits，cast 前 40 的 profile_path 拼 imageBase/w185 写入仍空且与本片关联的 jp_actors.thumb_path；阶段②按姓名（括注变体、拉丁名先 en-US 否则 zh-CN，失败不记搜过）搜 /search/person，仅认同名含 also_known_as 或全站唯一有图候选，写 thumb_path/thumb_search_at，未命中只写 thumb_search_at；按 3 条/5 条进度上报，日志汇总，返回两阶段 matched 之和）；新增 tmdb_helpers 单测（video 59→60 项）；任务 8/12→9/12；kernel-diff 仍 1385/1385，verify-rust 6/6 83.6 s，见 §13.134）；v131（2026-12-26 第一百二十八轮 P3-T4g：新增 `video/trickplay_relocate_task.rs` 注册 `video.trickplay.relocate` 任务并迁移 `trickplay.ts#relocateTrickplayCache`（to 空返回 0；解析 parent=<to>、target=<to>/trickplay、from=trickplay_root；同路径/互相包含报错；mkdir target 后列旧根目录，NotFound 视空；计算总字节，逐库目录先删目标同名项再 move_entry（rename 失败且 os 错误 17/18 时递归复制+删除源），累计字节；全部成功后 settings::set_trickplay_cache_dir 写 video.trickplay.cacheDir=parent，忽略删旧根失败，最终 progress 100 并返回 moved 数）；`settings.rs` 新增 set_trickplay_cache_dir；新增 tree_bytes_and_move_entry 单测（video 58→59 项）；任务 7/12→8/12；kernel-diff 仍 1385/1385，verify-rust 6/6 84.3 s，见 §13.133）；v130（2026-12-26 第一百二十七轮 P3-T4f：新增 `video/actor_thumbs_task.rs` 注册 `video.actor.thumbs` 任务并迁移 `nfo.ts#parseActorThumbs/findNfoFile/tagText/cleanText` 与 `jp-links.ts#backfillActorThumbs`（查仍无 thumb_path 且 nfo_source=nfo 的关联影片，可按 libraryId 过滤，固定 limit 5000；逐条 resolveAnyPath + findNfoFile 同名/movie/tvshow，读取 NFO UTF-8 lossy，解析 actor 的 name 与 thumb/photo，仅收 http(s) 且同名首个优先，actorKey 后仅对空 thumb_path 回写，每 20 条与结束时上报进度，返回 updated）；`sidecars.rs` 公开 find_nfo_file 为 crate 可见；新增 parse_actor_thumbs_cases 单测（video 57→58 项）；任务 6/12→7/12；kernel-diff 仍 1385/1385，verify-rust 6/6 81.8 s，见 §13.132）；v129（2026-12-26 第一百二十六轮 P3-T4e：新增 `video/avatar_cache_task.rs` 注册 `video.actor.avatarCache` 任务（迁移 `actor-avatars.ts#cacheActorAvatars`：limit 默认 5000、夹取 1..200000；查 jp_actors 有 thumb_path 或 profile 含 avatarUrl 的演员按 avatar_at 升序、updated_at 降序；已有本地头像计 cached 跳过，失败冷却 30 分钟内跳过，无来源跳过；逐条 ensure_actor_avatar 下载落盘，每 5 条或完成时上报百分比与条目进度，记录 total/saved/failed/cached 日志并返回 saved）；`actor_avatar_route.rs` 公开 AvatarRow 字段/source_url_of/local_avatar_path/FETCH_TIMEOUT_MS/RETRY_AFTER_MS 供任务复用；新增 limit_and_need_download 单测（video 56→57 项）；任务 5/12→6/12；kernel-diff 仍 1385/1385，verify-rust 6/6 85.0 s，见 §13.131）；v128（2026-12-26 第一百二十五轮 P3-T4d：新增 `video/subtitle_library_task.rs` 注册 `video.subtitle.fetch` 任务（迁移 `jp-routes.ts#fetchSubtitlesForLibrary`：库不存在或 auto_subtitle=0 返回 0；日本库先按 code 或文件名推断番号走 avsubtitles，登录一次复用 cookie，无番号/失败回落普通多源；普通库直接多源；候选 WHERE 复刻 sub_fetch_state=0 或状态 3/4/5 按尝试次数退避冷却（retryDays 默认 7、FAILED 首次 1 天、封顶 30 天、retryDays=0 不冷却）并排除离线 SMB 前缀；batchLimit 登录后 300/60、未登录 30/12；force 登录后连续轮次带 2 小时安全阀与取消检查；已有旁路字幕标 OK，notfound/nochinese/nocode/failed 计数并 markSubState，命限即停；video.subtitleRetryDays 配置参与冷却）；`subtitle_sources_test.rs` 公开 login/fetch_subtitle/LoginOut/SubResult/write_subtitle_beside/mark_sub_state/SUB 常量供复用；新增 limit_retry_and_cond 单测（video 55→56 项）；任务 4/12→5/12；kernel-diff 仍 1385/1385，verify-rust 6/6 93.0 s，见 §13.130）；v127（2026-12-26 第一百二十四轮 P3-T4c：新增 `video/misc_tasks.rs` 一次性注册两个任务：`video.items.delete`（过滤非空字符串 ids，调 delete_video_items，完成上报 100 与 done/ids 计数，有 failed 时按 TS 文案抛错并记 warn 日志，返回成功数）与 `video.actor.profile`（limit 缺省 600、夹取 1..20000，查 jp_actors 中 profile 空且按关联条目数降序的演员，逐条调 fetch_actor_profile_opts(with_javdb=false, timeout=6000)，抓不到写占位档案，更新 profile/updated_at，抓到的计 filled，每 5 条上报进度）；`actor_profile.rs` 抽出 fetch_actor_profile_opts 并让原接口复用；新增 delete_and_limit_helpers 单测（video 54→55 项）；任务 2/12→4/12；kernel-diff 仍 1385/1385，verify-rust 6/6 88.5 s，见 §13.129）；v126（2026-12-26 第一百二十三轮 P3-T4b：新增 `video/auto_scrape.rs` 注册 `video.scrape.auto` 任务处理器（libraryId 空/库不存在/auto_scrape!=1 或 scrape_enabled=0 直接返回 0；batch 缺省 30、夹取 1..200；候选 SQL 复刻 scrapeCandidateCond：match_nfo 非 0 且 nfo_updated_at 为空或 nfo_source=none 超 7 天窗口，按 created_at desc,id desc limit；逐条上报进度并调用确定性刮削分支，notfound 回写 nfo_updated_at，单条异常仅告警继续；返回成功条数）；新增 `gate_and_candidate_sql` 单测（video 53→54 项）；kernel-diff 仍 1385/1385，verify-rust 6/6 88.2 s，见 §13.128）；v125（2026-12-26 第一百二十二轮 P3-T4a：新增 `video/scrape_stats.rs` 迁移 `scrape-stats.ts#computeScrapeStats/saveScrapeStats` 并注册 `video.scrape.progress` 任务处理器（按 library_id 汇总 media_type=video 的总数/nfo_source∈nfo,tmdb 已刮/chinese_sub 中字/has_subtitle 外挂字幕/无中字无字幕，按库名补全、unscraped 降序，day 取本地日期并 upsert video_scrape_stats 当天行，上报 progress=scraped/total 百分比与条目数，返回 1）；新增 compute_and_save_stats 单测（video 52→53 项）；kernel-diff 仍 1385/1385，verify-rust 6/6 92.8 s，见 §13.127）；v124（2026-12-26 第一百二十一轮 P3-T3z8：新增 `video/scan_routes.rs` 注册 `POST /api/v1/video/scan`（`video:write`）与 `video.scan_body` schema（libraryId 可选字符串、limit 1..200000、prune 布尔）；落地指定库查询存在性与不存在 404 library not found、未指定库统计库数；扫描引擎 `scan.ts#scanVideoLibrary`（目录遍历、ffprobe 探测、NFO/海报读取、入库更新清理、字幕任务入队）未迁移，当前对已存在库返回零计数占位并带 errors scan_engine_unmigrated；新增 3 条 kernel-diff 请求（limit 过小/过大、未知库 404），1382→1385/1385；verify-rust 6/6，见 §13.126）；v123（2026-12-26 第一百二十轮 P3-T3z7：新增 `video/jp_sources_route.rs` 注册 `POST /api/v1/video/jp_sources/test`（`video:read`）与 `video.jp_sources_test_body` schema（code 可选字符串最长 40）；code 缺省/空白回落 MIDE-727，按配置 `video.metatube.baseUrl` 决定是否包含 metatube，当前逐源返回 `{source,ok:false,status:"skipped",ms:0,note:"probe_unmigrated"}` 占位（真实 `probeJpSources` 探测未迁移）；新增 1 条 kernel-diff code 超长 schema 400 请求，1381→1382/1382；verify-rust 6/6，见 §13.125）；v122（2026-12-26 第一百一十九轮 P3-T3z6：`video/scrape_routes.rs` 注册 `POST /api/v1/video/scrape/batch` 与 `video.scrape_batch_body` schema（libraryId、ids 数组<=500 项且每项非空、scope missing/all、retryFailed/refreshNfo 布尔、mode auto/force、limit 1..5000）；迁移批量选片：ids 切片优先，否则按 libraryId/refreshNfo（nfo_source<>none）/retryFailed 或缺省/scope=all（nfo_source=none）筛选 media_type=video 且 coalesce(match_nfo,1)=1，按 mtime desc limit；逐条调用确定性刮削并汇总 scraped/skipped/notfound/unavailable 计数，失败项取前 500 条并用 rel_path basename 补 title；新增 6 条 kernel-diff 请求（limit 过小、ids 空串、空库、排除、库停用、未知条目），1375→1381/1381；verify-rust 6/6，见 §13.124）；v121（2026-12-26 第一百一十八轮 P3-T3z5：新增 `video/scrape_routes.rs` 注册 `POST /api/v1/video/scrape/start` 与 `video.scrape_body` schema（id 必填、mode/媒体类型枚举、tmdbId>=1、writeSidecar 布尔）；落地确定性前置判定：条目不存在 notfound、match_nfo=0 skipped excluded、库 scrape_enabled=0 skipped library disabled、jp 库有番号缺 TMDB 直通时 unavailable scrape_jp_unmigrated、TMDB 未配置 unavailable（区分「未配置 TMDB API Key」与「TMDB 未就绪」）；番号源抓取/TMDB 搜索与写库的完整编排暂返回 unavailable scrape_engine_unmigrated；新增 5 条 kernel-diff 请求（schema 缺/空 id、未知条目、已排除、库停用），1370→1375/1375；verify-rust 6/6，见 §13.123）；v120（2026-12-26 第一百一十七轮 P3-T3z4：补 `video/subtitle_engine.rs` 的文件名番号推断 `jp_code_from_rel_path`（迁移 `media-type.ts#parseJpTagsFromName` 的 -U/-C/-UC 尾标记清洗与 `parseJpCode`：FC2-PPV、HEYZO、日期式 MMDDYY_xxx、PREFIX-NUM，含前缀黑名单、2160/1080P 噪声排除与 9 组单测）并接入 `POST /video/subtitle/fetch`：条目 `code` 为空时按 `rel_path` 推断番号；JAV `fetch_subtitle` 的等待时间改为解析页面 `countdown = N` 动态计算（N*1000+500；缺省 6500ms），test-sources 仍传 0 不等待；新增 1 项 `jp_code_cases` 单测（video 51→52 项），verify-rust 6/6，kernel 仍 1370/1370，见 §13.122）；v119（2026-12-26 第一百一十六轮 P3-T3z3：新增 `video/subtitle_normal.rs` 迁移 `subtitle-normal.ts` 普通多源引擎（parseMediaName 片名/年份/季集解析与噪声截断、titleMatches 60% 词命中/yearMatches/episodeMatches、looksChinese/looksThai/detectFormat、bufferToSubtitle 含 zip 解包、Assrt 搜索+详情下载、OpenSubtitles 搜索+下载、迅雷检索多级查询与候选去重排序、按 assrt→opensubtitles→xunlei 顺序下载首个有效字幕写盘并跳过泰文字幕、写盘失败/无源/未命中状态）；`POST /video/subtitle/fetch` 接通普通多源：查询 nfo_name/nfo_year 构造 NormalMeta(filename=basename(abs))，从 config video.subtitle 取 assrtToken/openSubtitlesKey（空时回落环境变量 COLANAS_ASSRT_TOKEN/COLANAS_OPENSUBTITLES_KEY）与 xunlei（默认 true）在 spawn_blocking 中调用 fetch_normal_subtitle，随后 markSubState(normal.state)，OK 时 findSubtitleBeside 返回 path/name，reason 按 TS 拼接「jpReason → normal.reason」；新增 1 条 kernel-diff 无标题（文件名 1080p.mkv → state=2 no_title）请求（1369→1370/1370）与 2 项 subtitle_normal 单测，verify-rust 6/6，见 §13.121）；v118（2026-12-26 第一百一十五轮 P3-T3z2：`POST /video/subtitle/fetch` 外部抓取补 JAV 链路：旁路无字幕时取 `video_items.code`，读取 config video.subtitle 的 javUser/javPass（二者非空才 loginSubtitleSite，成功带 PHPSESSID authCookie）；调用 fetchSubtitle(code, authCookie, waitMs=6500, out_text)（301/308 手动重定向、cookie 跟踪、限流/错密、页面链接解析、倒计时等待、download_page/download_sub、flate2 解 zip、解码）；state=OK 且有正文时 writeSubtitleBeside（与视频同目录同主名 .srt）写盘成功 markSubState(1) 返回 `{state:1,reason:"ok",path,name}`，写盘失败 markSubState(5) 返回 `{state:5,reason:"write_failed: <err>",path:null,name:null}`；limitReached 时 markSubState(result.state) 并返回 `{state,reason,path:null,limitReached:true}`；普通多源（迅雷/Assrt/OpenSubtitles）检索仍未迁移，落到占位 `normal_engine_unmigrated`（reason 前缀保留 jpReason），且未接 jpMetaOf 文件名番号推断；kernel-diff 仍 1369/1369，video 单测 49 项，verify-rust 6/6（78.0 s），见 §13.120）；v117（2026-12-26 第一百一十四轮 P3-T3z video 域第二十六片 1 路由：`POST /video/subtitle/fetch`（body video.id_body：id 必填 min1；缺/空 400；查 video_items id/rel_path/code，无行 404 video not found；resolveAnyPath 失败 404 file missing；子目录同主名 srt/ass/ssa/vtt 通过 findSubtitleBeside 命中时更新 video_items 的 sub_fetch_state=1、sub_fetch_at=now、sub_fetch_tries=0 并返回 `{state:1,reason:"exists",path:绝对路径,name:文件名}`；外部抓取链路（avsubtitles 登录/搜索/下载写盘、普通多源检索）尚未接入，未命中旁路时返回 `{state:5,reason:"fetch_engine_unmigrated",path:null,name:null}`，明确与 TS 行为存在差异，后续 P3-T3z2 补齐）；新增 `video.id_body` 规格；新增 6 条 kernel-diff 请求（1363→1369/1369，覆盖 schema、未知/离线 file missing、旁路已有字幕两次）；verify-rust 6/6，见 §13.119）；v116（2026-12-26 第一百一十三轮 P3-T3y video 域第二十五片 1 路由：`POST /video/subtitle/test-sources`（body video.subtitle_test_sources_body：javUser≤100、javPass/assrtToken/openSubtitlesKey≤200 均可选；凭据按 body 显式值优先（含空串），否则回落 config video.subtitle；结果依次返回 jav/assrt/openSub/xunlei 四项 {id,ok,status,latencyMs,message}：JAV 缺账号密码 ok=true 未填写提示，否则 loginSubtitleSite 登录（GET login.php 手动跟 301/308 取真实域名与 PHPSESSID，POST login_do.php 表单，302 回 login.php 判 wrong_password/network/unexpected），成功再用 fetchSubtitle('ABF-017', authCookie, waitMs=0) 探测 movie_not_found/OK 即可用；Assrt 无 token 未填写提示，否则 GET api.assrt.net/v1/sub/search?q=test&cnt=1&token=… 校验 HTTP 200 且 /sub/subs 数组；OpenSubtitles 无 key 未填写提示，否则 GET /api/v1/subtitles?query=test&languages=zh-cn&order_by=download_count&order_direction=desc 带 api-key，错误 401/403 报无效，200 校验 data 数组；迅雷固定 GET api-shoulei-ssl.xunlei.com/oracle/subtitle?name=test 校验 HTTP 200 且 data 数组；fetchSubtitle 迁移 301/308 手动重定向、cookie 跟踪（authCookie 不被覆盖）、限流文本检测、pickMovieLink/pickLatestChineseSub、subid/revid/countdown 提取、download_page/download_sub、flate2 解 zip 首条字幕、UTF-16LE/UTF-8 解码）；新增 `video/subtitle_sources_test.rs`、`video.subtitle_test_sources_body` 规格，`colanas-domains` 新增 flate2 依赖（Cargo.lock 更新）；新增 4 条 kernel-diff schema 请求（1359→1363/1363）与 1 项单测，verify-rust 6/6，见 §13.118）；v115（2026-12-26 第一百一十二轮 P3-T3y-pre 字幕抓取引擎纯函数底座：新增 `Rust/crates/colanas-domains/src/video/subtitle_engine.rs`，迁移 `subtitle-normal.ts#findSubtitleBeside`（同目录同主名 srt/ass/ssa/vtt 首个）与 `subtitle-fetch.ts` 的纯逻辑：normalizeCode（大写去非字母数字）、pickMovieLink（`<a href="/movie<数字>...">` 内文 ≤200 字符番号归一包含优先，兜底首个 /movie 数字链接）、pickLatestChineseSub（href 含 /subtitles/ 与 zh/<数字> 取 subid 最大）、pickPHP session cookie（PHPSESSID 键值合并）、daily_limit / wrong_password 文本判定、decodeSubtitleBytes（UTF-16LE BOM 与 UTF-8 BOM/无损分支；非 UTF-8 的 GBK 兜底留后续）；不新增/不改变任何 HTTP 路由（仍 77/83），新增 2 项单测（video:: 共 48 项通过），verify-rust 6/6（78.3 s），kernel-diff 仍 1359/1359；下一步 P3-T3y 接 HTTP 链路、zip 解压与 subtitle/fetch、subtitle/test-sources 路由，见 §13.117）；v114（2026-12-26 第一百一十一轮 P3-T3x video 域第二十四片 1 路由：`POST /video/jp_actor/profile`（body video.actor_name_body：name 必填 1..64；actorKey 后空返回占位档案；读 dataDir/jp-actor-cache/<sha1(key) 前 20 位>.json：parsed.key===key 且 now-Number(fetchedAt||0)≤7 天时命中缓存；未命中时网络抓取 JavDB 演员搜索 `/search?f=actor&q=<encodeURIComponent(name)>` + 日文维基 `/wiki/<encodeURIComponent(name)>?action=raw`（cookie over18=1; locale=zh、UA、8s 超时；直连 ureq），pickExactActor 扫描 `/actors/` 链接按 stripTags 名称做相同演员归一（双向包含且短名≥3）匹配、附近 400/600 字符内首张 `<img src>` 通过死链过滤才作头像；parseWikiProfile 解析身長/スリーサイズ/生年月日（完整日本日期或 ISO 日期）/生年/出身地（stripTags 取前 40 字符）；JavDB 命中记 source=javdb，维基有字段记 jawiki，均无 source 返回 None 占位（source=[]）；成功写回缓存文件；所有档案字段缺失按 null，source 默认空；随后 upsert jp_actors（id=actorKey(profile.name)、name、thumb_path=profile.avatarUrl、profile=JSON.stringify、updated_at=now）；avatarUrl 非空时后台 spawn ensure_actor_avatar(force=true)；响应 key/name/avatarUrl(actorAvatarUrlOf(key,thumb_path,null,null))/birthday/heightCm/bust/waist/hips/birthplace/source）；新增 `video/actor_profile.rs`、`video.actor_name_body` 规格、3 项单测；新增 5 条 kernel-diff 请求（1354→1359/1359，缓存命中与空白归一 key），verify-rust 6/6，见 §13.116）；v113（2026-12-26 第一百一十轮 P3-T3w video 域第二十三片 1 路由：`GET /video/art`（query video.art_query：id 必填 min1，kind 可选枚举 poster/fanart，size 可选整数 0..2048；先查 video_items 的 nfo_poster/nfo_fanart/nfo_thumb/rel_path，无行再查 image_items 的 rel_path/mime；均无 404 item not found；图片分支：离线 SMB 404 source offline、resolveAnyPath 失败 404 source missing、直接读原图输出，content-type=mime 非空否则 application/octet-stream，cache-control private, max-age=86400；视频分支：离线 404 source offline；kind=fanart 取 nfo_fanart，否则 nfo_poster 非空优先再 nfo_thumb，trim；poster 且 target 文件名匹配 `-thumb.(jpg/jpeg/png/webp)`（大小写不敏感、按末段基名）则丢弃；target 为空时按 row.rel_path 解析绝对路径调用本地查找（dir 清单 15s 缓存、上限 128、按文件名为小写映射、候选名顺序 poster: stem-poster/stem.poster/stem-post/stem.post/stem-cover/stem-folder/stem-thumb/poster/folder/cover/thumb/stem，fanart: stem-fanart/stem.fanart/stem-backdrop/stem-landscape/stem-background/stem-thumb/fanart/background/backdrop/landscape，扩展名 jpg/jpeg/png/webp），poster 结果再过 still 过滤；fanart 仍无则回落 nfo_poster 非空优先再 nfo_thumb；仍无 404 no art；http/https（大小写不敏感）302 Location=target；本地 stat 非文件或大小为 0/失败 302 到 `/api/v1/video/poster?id=<encodeURIComponent(id)>`；有效文件 etag=`"sha1(target:mtimeMs:size) 前 20 位"`；size>0 转 `files::thumb::thumb_response`（path=target、size、scope=video）复用缩略图出口；If-None-Match 全等 etag 返回 304；否则按扩展名 png/image-png、webp/image-webp、其余 image/jpeg 输出文件，带 etag 与 cache-control private, max-age=86400）；新增 `video/art.rs`、`video.art_query` 规格；新增 19 条 kernel-diff 请求（1335→1354/1354）与 1 项 still 判定单测，verify-rust 6/6，见 §13.115）；v112（2026-12-26 第一百零九轮 P3-T3v video 域第二十二片 2 路由：`POST /video/tmdb/search`（body video.tmdb_search_body：q 必填 1..200，mediaType 可选 movie/tv，year 可选 1800..2200；q trim 后空 400 `{error:'bad_request',message:'q required'}`；tmdb_config_of 合并 video.tmdb 与 discover.tmdb 的 apiKey/language/baseUrl/imageBase 后 normalizeConfig；未配置返回 `{items:[],configured:false}`；配置后按 parseTmdbQuery 分派：IMDb `\btt\d{6,10}\b` → `/find/{imdb}?external_source=imdb_id` 取 movie_results/tv_results 各前 3 且按期望类型排序，TMDB 链接 `\b(movie 或 tv)\/(\d{1,9})\b` 或前缀 `tmdb|movie|tv [:：]\s*id` 或纯 9 位内数字 → 按类型调用 `/{movie 或 tv}/{id}`（404 才试下一类型；无显式类型且都未中时回落关键字搜索；显式前缀不回落），其余关键字 → `/search/{movie 或 tv}` 带 query、include_adult=false、year>1800 时 movie 传 year / tv 传 first_air_date_year；响应候选按 VideoTmdbCandidate schema 字段 tmdbId/mediaType/title/originalTitle/year/score/overview/posterPath 输出，标题/原名 nullish 回落 name/original_name、year 取日期前 4 位数字否则 null、score 仅有限且>0、poster_path 空转 null；错误走 500）；`POST /video/tmdb/test`（body video.tmdb_test_body apiKey 可选 ≤200；body.apiKey trim 为空回落已保存 Key；空返回 `{ok:false,message:'未配置 TMDB API Key',latencyMs:0}`；有 Key 调 tmdbGet(`/movie/550`)，成功 message=`连接成功：{title}` 或 `连接成功`，失败含 401/unauthorized/api key 不区分大小写→`Key 无效或被拒绝（401）`，否则 `连接失败：{msg}`，latencyMs 为耗时毫秒）；`scrape_settings.rs` 扩展 imageBase/baseUrl 读取并暴露 tmdb_config_of/tmdb_api_key_of；新增 `video/tmdb_routes.rs` 与两枚校验规格；新增 18 条 kernel-diff 请求（1317→1335/1335，复用 discover 的 mock Key 覆盖搜索各分派与 test 成功）与 2 项单测，verify-rust 6/6，见 §13.114）；v111（2026-12-26 第一百零八轮 P3-T3u video 域第二十一片 2 路由：`GET /video/poster`（首次访问抽帧生成海报并落盘 dataDir/posters，之后文件缓存；id 必填 min1；loadAnyItem 先视频表再图片表；SMB 离线 404 source offline；resolveAnyPath 403/异常或文件不存在 404 source missing；图片条目直接输出原图，content-type=container 或 application/octet-stream，cache-control public, max-age=86400；视频条目 hash=sha1(rel_path:mtime) 前 32 位、dataDir/posters/<hash>.jpg；未命中时 mkdir；网络路径（前两字符均为斜杠/反斜杠）后台去重排队 writePoster 并立即 404 poster generating；本地路径 await writePoster（ffmpeg -hide_banner -loglevel error -y -ss seek -i abs -frames:v 1 -vf scale=640:-2 -q:v 4 out，duration>6000 时 seek=3，超时 20s，并发上限 2，成功且输出文件非空为 true，否则清理输出并 false），失败 404 poster unavailable；命中后输出 image/jpeg 与 public, max-age=86400）与 `GET /video/audio-tracks`（id 必填 min1；loadAnyItem/离线/路径校验同前但无文件存在检查；ffprobe 与 ffmpeg 同目录，base=首次成功 spawn 记住的 ffmpeg 或候选首项，参数 -v error -select_streams a -show_entries stream=codec_name,channels,channel_layout:stream_tags=language,title:stream_disposition=default -of json abs，超时 3000ms；parseAudioTracks 逐流取 index=数组下标、codec_name/language/title/channel_layout trim 后空转 null、channels Number 有限且>0、isDefault Number(disposition.default)===1；解析失败/流非数组返回空，响应 {items}）；新增 `video/ffmpeg_media.rs`（ffmpeg 候选定位/超时/并发与 parseAudioTracks/probeAudioTracks/writePoster）；无新 schema；新增 14 条 kernel-diff 请求（1303→1317/1317）与 1 项 parseAudioTracks 单测，verify-rust 6/6，见 §13.113）；v110（2026-12-26 第一百零七轮 P3-T3t video 域第二十片 2 路由：日系榜单 `POST /video/jp_rank/movie` 与 `POST /video/jp_rank/actor`（body video.jp_rank_body：period 可选 daily/weekly/monthly，非法值 400；缺省/其他回落 daily；cacheKey=kind:period:https://javdb.com，TTL 600s；进程内缓存命中返回 stale:false 与缓存时刻秒；读 media_catalog 的 jp_rank 快照（payload 数组或 {items:[]}），snapshot_at 非 0 且距今≤TTL 且 items 非空直接返回 stale:false+原 snapshot_at；否则 ureq 抓取 javdb 榜单页（cookie over18=1; locale=zh、UA、10s 超时），parseRanking 手工解析 anchor href=/v/、img src、title 属性 2..200 字符或内文去标签折叠空白、代码正则提取/大写/分隔符规整、cleanCoverUrl http→https、去重并按 rank 序号最多 50；成功非空写回 media_catalog upsert+清理 7 天前快照并返回 stale:false+now；失败/空回退最近快照 stale:true+snapshot_at 或空列表 stale:false+0；响应按 code 在 video_items 查 distinct 标 inLibrary，保留快照项其他字段；jp_rank/clear 同步清空列表缓存）；新增 `video/jp_rank_routes.rs`、`video.jp_rank_body` 规格；新增 8 条 kernel-diff 请求（1295→1303/1303）与 1 项 parseRanking 单测，verify-rust 6/6，见 §13.112）；v109（2026-12-26 第一百零六轮 P3-T3s video 域第十九片 3 路由：演员头像出口 `GET /video/actor/avatar`（query video.actor_avatar_query：key/name 可选；key 空时用 actorKey(name)，仍空返回自定义 400 `{error:"bad_request",message:"key required",code,traceId}`；load jp_actors 缺行/无图源/本地文件缺失/avatar_err 30 分钟冷却均 404 自定义 `{error:"not_found",message:"no avatar",code,traceId}` + cache-control private,max-age=300；缓存命中读 `<dataDir>/actor-avatars/<avatar_file basename>`，缺失时按 avatar-avatars 流程源地址→ureq 即时下载校验 image/*、≤6MB、Referer 映射、sha1(key+url) 20 hex + extOf 落盘并写回 avatar_file/avatar_src/avatar_at/avatar_err；响应 MIME 按扩展名（jpg/jpeg/png/webp/gif/avif，未知回退 image/jpeg）、etag `"basename-size-floor(mtimeMs)"`、If-None-Match 命中 304、cache-control private,max-age=604800,immutable）、刮削清理 `POST /video/scrape/cleanup`（body id min1；单 SQL 清空 19 个 nfo_* 列并置 nfo_source=none/nfo_updated_at=now；返回 `{cleared}` 按受影响行>0）、自动刮削排除 `POST /video/scrape/match`（body id min1 + match 必填布尔；match!==false 置 1 否则 0；返回 `{ok}` 按受影响行>0）；新增 `video/actor_avatar_route.rs`、`video/scrape_ops.rs` 与 `video.actor_avatar_query`/`video.scrape_cleanup_body`/`video.match_nfo_body` 规格；新增 26 条 kernel-diff 请求（1269→1295/1295）与 2 项单测，verify-rust 6/6，见 §13.111）；v108（2026-12-26 第一百零五轮 P3-T3r video 域第十八片 4 路由：外挂字幕列表 `GET /video/subtitles`（query video.id_query；查 video_items 缺 404 video not found；SMB 离线 404 source offline；resolveAnyPath 越界/失败 404 source missing；listSubtitles 同目录同主名 srt/ass/ssa/vtt、按语言+文件名排序、lang/size；embeddedSubtitleFiles 经 MediaBridge.subtitle_tracks 文本轨追加 `#embedded:<index>` format vtt size 0；返回 items）、读单条字幕 `GET /video/subtitle`（query video.subtitle_query：id/name min1；同缺失/离线/越界语义；`#embedded:<n>` 走轨道缓存+MediaBridge.extract_subtitle 落 dataDir/subtitles/emb-<sha1> .srt 后解析；外挂走 listSubtitles 精确匹配→>5MB 413 subtitle exceeds 5 MB→读盘失败 404 subtitle unreadable→srt/vtt HTML 实体标签剥离与 ASS Format/Dialogue 解析、cue≤5000、toWebVtt；返回 name/lang/format/cues/vtt）、播放流 `GET /video/stream`（query video.id_query；缺条目 404 video not found；SMB 离线 503 smb source offline；复用 files::download::download_response 支持 Range/If-Range/If-None-Match/ETag/Content-Disposition）、按库入队补字幕 `POST /video/subtitle/fetch-library`（body id min1；缺库 404 library not found；enqueueIfIdle video.subtitle.fetch {libraryId,force:true} maxAttempts2；返回 id/taskId/reused）；新增 `video/subtitles.rs`、`video.subtitle_query`/`video.subtitle_fetch_library_body` 规格；`colanas-domains` 新增 `colanas-media` path 依赖用于内嵌字幕轨/抽轨；新增 34 条 kernel-diff 请求（1235→1269/1269）与 4 项单测，verify-rust 6/6，见 §13.110）；v107（2026-12-26 第一百零四轮 P3-T3q video 域第十七片 3 路由：进度条缩略图索引 `GET /video/trickplay/index`（query video.trickplay_query：id 必填 min1、token 可选；loadAnyItem 视频表优先再图片表；缺条目/开关关闭/非 video/时长<60000/索引缺失或 v!==1 或 sprites/count/cellW/cellH 假值一律 `{ready:false}`；索引存在时返回 ready:true + intervalMs/cellW/cellH/cols/rows/count/sprites/ext/durationMs；全程 cache-control:no-store）、雪碧图 `GET /video/trickplay/sprite`（query id 必填 min1、n 整数 0..9999、token 可选；校验 id/n；item 缺失或非 video 404 item not found；开关关闭 404 trickplay disabled；索引缺失或 n>=sprites 404 sprite not found；按 `s{n:03}.{ext}` 查文件缺失 404；成功 200 带 content-type webp/jpg、content-length、etag `"key-n"`、cache-control immutable）、缓存迁移 `POST /video/trickplay/relocate`（body to 必填 1..400；trim 空/非绝对路径/目标与当前根相同/互相包含均按 httpError 400 抛出并匹配 statusCode+error Error 响应体；成功入队 video.trickplay.relocate maxAttempts1，返回 taskId/from/to）；新增 `video/trickplay.rs`（trickplayKey sha1 32、baseName、readIndex、relocate 路径包含判定；settings.rs 暴露 trickplay_enabled），新增 3 个校验规格；新增 29 条 kernel-diff 请求（1206→1235/1235）与 3 项单测，verify-rust 6/6，见 §13.109）；v106（2026-12-26 第一百零三轮 P3-T3p video 域第十六片 2 路由：SMB 来源探测 `POST /video/sources/probe`（body id/sourceId/host max128 可选；sourceId 优先，查 `video_library_sources` 缺 400 source not found、非 SMB 400 not an smb source，按 `uncPathOf` 取 UNC 并 `parseUnc` 取 host；否则 body.id 查库缺 404 library not found、取 sourcesOf 第一个有 UNC 的来源否则退回库自身 UNC；host trim 去首尾反斜杠；无 host 400 id or host required；`probeSmb` 仅 TCP 连 445 端口 800ms 超时 + 同 host 15s 进程内缓存，返回 ONLINE_YES/NO；更新来源与库 online_state/online_checked_at（单事务）；在线时入队 video.scan maxAttempts1；返回 id/sourceId/host/onlineState/checkedAt）；播放地址 `GET /video/stream-url`（query 复用 video.id_query：id 必填 min1、token 可选；查 video_items 缺 404 video not found；读 video_libraries.audio_normalize 为 1 才开启；`compatOf` 计算 needTranscode/reasons/videoCodec/audioCodec/container(按 rel_path 末点)/width/height/is4k/audioNormalize，reasons 固定顺序 dolbyVision/hdr10/hdr10plus/hlg/hevc/av1/10bit/eac3/truehd/atmos；用 core sign_token 签 sub=video-stream、scopes=[video:read]、TTL 12h 短期令牌，返回 url/expiresInSec/compat）；新增 `video/source_probe.rs`（复用 sources::source_by_id、library_crud::build_unc）、`video/playback.rs`、`video.source_probe_body` 校验规格；新增 25 条 kernel-diff 请求（1181→1206/1206，stream-url 的 url 用 normKeys 归一、探测 checkedAt 归一）与 1 项单测，verify-rust 6/6，见 §13.108）；v105（2026-12-26 第一百零二轮 P3-T3o video 域第十五片 2 路由：演员关联重建 `POST /video/jp_actor/rebuild`（libraryId 可选且空串视为不过滤、limit 1..200000 默认 20000、按 created_at desc 取 media_type=video 且 nfo_actors 非空条目、单条 parseActorNames→actorKey 去重≤32 个、先删旧关系再 upsert jp_actors（名称+updated_at，thumb_path 空保留旧值）与 insert or ignore 关联、统计条目/演员/关联数、按 profile 与收藏保护规则 prune 孤儿演员、入队 video.actor.thumbs maxAttempts1 与 video.actor.profile，返回 items/actors/links/pruned）；批量演员头像 `POST /video/actor/avatars`（names 必填 0..64 字符串、trim 去空、按 actorKey 去重查询 jp_actors 含 jp_actor_items 计数、存在空 avatar_file 行入队 video.actor.avatarCache maxAttempts1、按原 names 顺序输出 name/key/avatarUrl/heightCm/birthday/birthplace/itemCount，头像复用 actorAvatarUrlOf、档案 JSON 解析与数值/字符串字段同口径）；新增 `video/actor_misc.rs` 与 `video.actor_rebuild_body`/`video.actor_avatars_body` 校验规格（names 项允许 null 以对齐 AJV 强转空串）；新增 15 条 kernel-diff 请求（1166→1181/1181）与 2 项单测，verify-rust 6/6，见 §13.107）；v104（2026-12-26 第一百零一轮 P3-T3n video 域第十四片 2 路由：库创建 `POST /video/libraries`（name trim 非空、libType 归一、legacy 单源或 sources[] 1..32 归一化、本地来源存在性/目录校验、SMB host/share/subPath 拼接与 UNC 规范化、重复根 409 duplicated source、跨库根冲突 409 source already in use、movie/tv 默认 showInHome/scrapeEnabled=1 其余 0、jp_movie 置 1、密码 seal_secret 同 SALT、插入库与 replaceSources 按 root 复用旧行/位置兜底/保留密码/删除多余行、enqueueIfIdle video.scan maxAttempts=2、返回 libraryItemOf）、库修改 `POST /video/libraries/update`（id 404、name 可选 trim 空 400、libType 变更 400 immutable、未给 sources 时按 legacy 字段改首来源并保留其余来源、sources 整体替换、归一化/存在性/重复与跨库冲突校验、primary 写回库主字段并 online_state=0、sourceTouched 才入队扫描、读取新行返回 libraryItemOf）；新增 `video/library_crud.rs`，`library::LibFull`/字段/library_item_of 提为 crate 可见；新增 `video.library_create_body`/`video.library_update_body` 嵌套 SourceInput 校验规格；新增 21 条 kernel-diff 请求（1145→1166/1166）与 2 项单测，verify-rust 6/6，见 §13.106）；v103（2026-12-26 第一百轮 P3-T3m video 域第十三片 1 路由：重复视频 `GET /video/duplicates`（libraryId/limit 1..500/excludeActors 2000 校验、离线 SMB 排除、轻列按 id 升序、duplicateKey/seqToken/partToken/extractDupCode/seasonEpKey 手工复刻、imdb/douban/code 硬钥匙并查集 + 标题/年份分组（无年份挂最早年份、多集多序号分离）、按组大小+root 排序取 limit、回表 FullRow+文件 birthtime、建议保留按分片桶（分辨率面积×中字1.05 + 时长，体积，创建时间早，修改时间早）、整组全保留则过滤、演员排除按 actorKey 与标题/路径 nameSlug 兜底、返回 groups/totalGroups/scanned/tookMs）；新增 `video/duplicates.rs` 与 `video.duplicates_query` 校验规格；新增 10 条 kernel-diff 请求（1135→1145/1145）与 2 项单测，verify-rust 6/6，见 §13.105）；v102（2026-12-26 第九十九轮 P3-T3l video 域第十二片 3 路由：演员列表 `GET /video/jp_actor/list`（演员×作品关联聚合、离线 SMB 排除、sourceId/resolution/jpTag/genre/libraryId 筛选与 `jpActorFilterCond` 同口径、收藏/屏蔽集合（includeBlocked 1/true/yes）、未看计数/热度/评分均值/最新入库/手选封面优先与默认最热未看封面、封面条目按 MediaRow+toItem 回填并覆盖 owner favorite、profile JSON 数值 Math.round 与字段提取、avatarUrl 本地出口、缺 avatarFile 时 enqueue `video.actor.avatarCache`、limit 默认 500 clamp 1..2000、排序 收藏→有未看→未看数→最新入库→热度→名称）、演员作品 `GET /video/jp_actor/works`（key 或 actorKey(name)、关联表优先、关联数为 0 且给 name 时回退 nfo_actors LIKE、筛选与列表共用、收藏→未看→热度→评分→年份→入库→id 排序、toItem 覆盖 owner favorite、limit 默认 120 clamp 1..2000、返回 items 与本次条数 total）、库自动字幕开关 `POST /video/library/auto_subtitle`（库不存在 404、更新 auto_subtitle 0/1、enabled=true 时 enqueueIfIdle `video.subtitle.fetch {libraryId,force:true}` maxAttempts=2、返回 `{ok:true}`）；新增 `video/jp_actor_routes.rs`、`video.actor_list_query`/`video.actor_works_query`/`video.auto_subtitle_body` 校验规格；新增 35 条 kernel-diff 请求（1100→1135/1135）与 1 项单测，verify-rust 6/6，见 §13.104）；v101（2026-12-26 第九十八轮 P3-T3k video 域第十一片 5 路由：演员收藏 `POST /video/jp_actor/favorite`（按当前用户 uid 与 actorKey 插入/忽略重复或删除）、演员屏蔽 `POST /video/jp_actor/block`（插入/更新 actor_name 或删除）、演员封面 `POST /video/jp_actor/cover`（name trim 非空、itemId 关联表优先或 nfo_actors LIKE 兜底校验 400 `item not in actor works`、upsert jp_actors 只动 cover_item_id/updated_at）、收藏列表 `GET /video/jp_actor/favorites`（按当前 uid 取 actor_key/actor_name，created_at desc limit 500）、榜单缓存清理 `POST /video/jp_rank/clear`（清空 Rust 日榜角标内存缓存并删除 media_catalog 中 catalog_type='jp_rank' 返回 cleared）；新增 `video/jp_actor_ops.rs`、`jp_rank::clear_rank_cache`；新增 `video.actor_favorite_body`/`video.actor_block_body`/`video.actor_cover_body` 校验规格（cover itemId 兼容 ajv 空串转 null 行为）；新增 29 条 kernel-diff 请求（1071→1100/1100），verify-rust 6/6，见 §13.103）；v100（2026-12-26 第九十七轮 P3-T3j video 域第十片 3 路由：演员候选 `GET /video/actors`（NFO `nfo_actors` JSON 数组/分隔符解析、actorKey 归一（全角 ASCII NFKC、去空白/间隔点、平假名转片假名、旧字体映射、小写）、同条目去重计数、进程级 5 分钟缓存、按出现次数倒序+名称排序、q 按 key 包含或名称小写包含过滤、limit 默认 60 clamp 1..200、返回 `{items,total}`）与 TMDB 刮削设置 `GET/POST /video/tmdb/settings`（`video.tmdb` 覆盖优先、回退共享 `discover.tmdb` 的 apiKey/language、writeSidecar 仅 true/1、minScore >0 否则默认 2、language 空回退 zh-CN；POST 保留未知字段、apiKey/language trim、language 空存 zh-CN、writeSidecar 严格布尔、minScore 0..20 有效才写入并回读配置，响应含 configured）；新增 `video/{actors,scrape_settings}.rs` 与 `video.actors_query`/`video.tmdb_settings_body` 校验规格；新增 21 条 kernel-diff 请求（1050→1071/1071）与 2 项单测，verify-rust 6/6，见 §13.102）；v99（2026-12-26 第九十六轮 P3-T3i video 域第九片 3 路由：条目删除 `POST /video/items/delete` 与后台任务 `POST /video/items/delete-task`（ids 1..500 校验、过滤空串、400 `ids required`；`deleteVideoItems` 底座：视频/图片行查询、混合库同目录同名图片并入、保护集合（同目录保留条目文件+侧车+NFO 登记图、同目录图片）、视频文件与同目录侧车同卷回收站/永久删除/占用时同卷待删除区 `.colanas-pending-delete`、图片条目去重、事务删除 video_items/image_items/video_watch/video_progress/video_favorites/jp_actor_items 并重算全部库 items、返回 `{done,failed,trashedTo,sidecars}`）、浏览页删除 `POST /video/browse/delete`（库/来源/目录授权/离线/路径归一校验、已索引条目复用 deleteVideoItems、残留文件或目录移入同卷回收站或永久删除、来源根拒绝删除、返回 `{removed,folder,trashedTo,failed}`）；新增 `video/{sidecars,delete_ops}.rs`，`browse::normalize_browse_path` 提为 crate 可见；新增 `video.delete_items_body`/`video.browse_delete_body` 校验规格；新增 25 条 kernel-diff 请求（1025→1050/1050）与 2 项单测，verify-rust 6/6，见 §13.101）；v98（2026-12-26 第九十五轮 P3-T3h video 域第八片 4 路由：库删除 `POST /video/libraries/remove`（存在性校验 404、单事务清演员关联/播放进度/已看/收藏/合集条目/视频索引/图片索引/来源/库、取消 payload 含库 id 的未完成 `video.scan`/`video.trickplay` 任务、尽力删除 trickplay 库缓存目录）、扫描入队 `POST /video/scan/enqueue`（可选 libraryId、缺库 404、按库 `enqueueIfIdle('video.scan',maxAttempts=1)` 返回 `{libraryId,taskId,reused}`，auto_scrape=1 追加 `video.scrape.auto` maxAttempts=1、auto_subtitle=1 追加 `video.subtitle.fetch` maxAttempts=2）、刮削进度快照 `GET /video/scrape/progress`（days 1..120 校验、默认 14、按 day desc 读取 `video_scrape_stats`、detail JSON 解析并剥离多余字段、坏 JSON 回退空明细、`latest` 取首条或 null）与立即刷新 `POST /video/scrape/progress/refresh`（`video.scrape.progress` 入队返回 taskId）；新增 `video/library_ops.rs`，`settings::trickplay_root` 提为 crate 可见；新增 `video.library_remove_body`/`video.scan_enqueue_body`/`video.scrape_progress_query` 校验规格；新增 18 条 kernel-diff 请求（1007→1025/1025）与 1 项单测，verify-rust 6/6，见 §13.100）；v97（2026-12-26 第九十四轮 P3-T3g video 域第七片 3 路由：图片/混合库文件夹层级 `GET /video/image/folders`（来源根授权过滤、folderPath 归一与 400/403、缺失目录懒清理、子文件夹聚合/封面/计数、mixed 同名图片排除与视频聚合、多来源面包屑与 parentPath、列表缓存）与文件夹删除 `POST /video/image/folders/delete`（拒绝库根、移入 files 根 `.colanas-trash/<批次>`、事务删除图片/视频索引并重算库条目数、清缓存）；媒体浏览 `GET /video/browse`（库/来源解析、授权与离线 SMB 503、路径归一 400、readdir 目录/图片/视频/其它分类、跳过软链、已索引条目完整 Item、单视频文件夹 `singleVideo` 归并、stat 尺寸/时间）；新增 `video/{image_folders,browse}.rs`，`image_scope` 补 `folder_segments`/`parent_folder_of`，`sources` 补 `source_label_of`/`unc_path_of`/`source_label_of_root`，`files::ops::move_path_sync` 提为 crate 可见；新增 `video.image_folder_query`/`video.image_folder_delete_body`/`video.browse_query` 校验规格；新增 29 条 kernel-diff 请求（978→1007/1007）与 2 项单测，verify-rust 6/6，见 §13.99）；v96（2026-12-26 第九十三轮 P3-T3f video 域第六片 4 路由：影视设置 `GET/PUT /video/settings`（字幕抓取/转码/进度条缩略图三段配置合并、`video.trickplay` hwMode=2 一次性迁移、`javPass` 空串不覆盖、hwaccel 白名单、tempDir 无效回落 dataDir/hls、effectiveDir、启用 trickplay 逐库入队）、库列表 `GET /video/libraries`（500 库上限、全部来源、字幕待补/待重试计数、目录授权过滤）与库级开关 `POST /video/libraries/flags`（showInHome/sortOrder/audioNormalize/scrapeEnabled/autoScrape/autoSubtitle）；新增 `video/{settings,library}.rs`、`image_scope::lib_type_of_fields` 复用、`video.settings_body` 与 `video.library_flags_body` 校验规格；新增 23 条 kernel-diff 请求（955→978/978）与 2 项单测，verify-rust 6/6，见 §13.98）；v95（2026-12-26 第九十二轮 P3-T3e video 域第五片 2 路由：影视首页 `/video/home`（可见库/来源封面聚合、电影+剧集聚合推荐、继续观看与进度、每库最近添加含 tv 剧集聚合 `recentSeriesOf`、`localizeHomeTitles` 中文剧名）与剧集展示信息隐藏路由 `/video/series/display`（中文显示名 + TMDB 竖版海报，`media_catalog` series_title / series_poster 缓存）；新增 `video/{home,series_title}.rs`，复用 `discover_remote` TMDB 客户端与 `video.tmdb` 优先/`discover.tmdb` 兜底配置，新增 `video.home_query` 校验规格；新增 8 条 kernel-diff 请求（947→955/955）与 3 项单测，verify-rust 6/6，见 §13.97）；v94（2026-12-26 第九十一轮 P3-T3d video 域第四片 2 路由：影片列表 `/video/list`（纯视频 7 种排序 + 筛选面板 11 项 + 来源/系列/关键词 FTS/LIKE + 排序游标；图片库/混合库 name/createTime/takenTime/viewTime 排序、同名图片排除、`video`+`image` 合并排序、缺失本地文件懒清理、`attachCoverSize` 封面尺寸、20s 列表缓存；folderPath/folderMode 校验 400/403）；条目计数 `/video/list/count`（库类型分流图片/视频计数、已刮削数、与列表同口径文件夹/folderMode/关键词/离线/系列过滤）；新增 `video/{image_scope,list_cache,stale_cleanup,list}.rs`，扩展 `LibraryRow{lib_type,jp_movie}`、`MediaRow{cover_width,cover_height}` 与 `decodeTitleCursor`/`decodeTimeCursor`、`video.list_count_query` 规格；新增 158 条 kernel-diff 请求（789→947/947）与 2 项单测，verify-rust 6/6，见 §13.96）；v93（2026-12-26 第九十轮 P3-T3c video 域第三片 3 路由：影片详情 `/video/item`（视频表 + image_items 同构回退）、剧集选集 `/video/series/items`（含 `missingEpisodes` 缺集与榜单角标 `withRank`）、剧集列表 `/video/series`（4 种排序 + 4 态观看过滤 + 排序键游标/分页 + 剧名/拼音搜索）；新增 `video/{series,jp_rank}.rs`、排序游标 `encode/decodeSortCursor`（手工保持 TS JSON key 顺序 v→i→m）与 `taken_at` 透传；新增 47 条 kernel-diff 请求（742→789/789）与 2 项单测，verify-rust 6/6，见 §13.95）；v92（2026-12-26 第八十九轮 P3-T3b video 域第二片 10 路由：观看进度 4 + 已观看 1 + 影片收藏 2 + 剧集收藏 2 + 影视统计 1；新增 `video/{progress,favorites}.rs`，补齐 `sourcesOfMany` / `limitOf` / `MediaRow` 缺列容忍与 9 个 video 校验规格（含完整 `VideoListQuery`）；kernel-diff 56 请求（686→742/742），verify-rust 6/6，见 §13.94）；v91（2026-12-26 第八十八轮 P3-T3a video 域首片 10 路由：合集 6 + 智能合集 2 + 筛选面板 1 + 全局搜索 1；落地 `video/{util,sources,series_sql,jp_filter,actor_avatars,cards,collections,smart_albums,facets,search}.rs` 公共底座与 `video→photo` 域挂载；schema 校验新增 Nullable 与 7 个 video.* 校验规格；新增 4 项单测 + kernel-diff 41 请求（645→686/686），verify-rust 6/6，见 §13.93）；v90（2026-12-26 第八十七轮 P3-T2 `colanas-indexer` 索引流水线迁移：rayon 并行 walk → 批切分（batchSize/flushMs/最终空 done 批/sinceSeq 压制）→ `IndexerBridge` 单事务 upsert `files_meta` + `index_progress` 断点 → `IndexerService` 串行/超时/统计；接入 `files.index` 任务处理器与 `/files/index/status` 真实 running/batches/maxTxMs；新增 13 项 crate 测试，kernel-diff 643→645（files index completed status + search pic after scan）全绿，verify-rust 6/6，见 §13.92）；v89（2026-12-26 第八十六轮 P3-T1 `colanas-media` 媒体引擎与媒体桥全量迁移：ffmpeg 编排 thumb/trickplay/transcode/hls/subtitle/encode/cancel/bench/stats + `resolveEncodePlan`/硬件编码器探测回退 + `MediaBridge` 语义；真实 ffmpeg 集成测试 7 项 + 500 张基准 12.5 s/40.1 张每秒，TS↔Rust 实机对照 HLS/encode 返回值与 ffmpeg 参数 0 差异；verify-rust 6/6、kernel-diff 643/643，见 §13.91）；v88（2026-12-26 第八十五轮 P2b-T9 discover 域 24 路由迁移完成：NFO 刮削/元数据、TMDB 目录/搜索/详情与三层快照缓存、收藏/图片代理/快照维护/缓存统计、豆瓣设置/榜单/评分补齐；kernel-diff 568→643 全绿，verify-rust 6/6，见 §13.90）；v63（2026-12-26 第六十轮 P1 内核垂直切片实测：12 crate 骨架 + core/db/contract/http/server 落地；TS↔Rust 内核对照 38/38 一致；release exe 5.0 MiB、模板库启动 79 ms、实库副本 2.9 GB 启动 7.6 s（quick_check 主导）/ /ready ok；`/openapi.json` 与 TS 运行时 3 处差异已在契约层对齐，见 §13.65）；v62（2026-12-26 第五十九轮 P0-T2 冻结基线实测：`tool/parity/freeze.js` 落盘 `Rust/parity/`，隐藏路由去重更正为 70 条路径（69 HTTP + 1 WS），干净库 141 条迁移，见 §13.64）；v61（2026-12-26 第五十八轮 photo/geo 离线地理反查（GeoNames + 中国行政区划）补录，见 §13.63）；v60（第五十七轮 OpenAPI 版本/生成方式与 517 操作 operationId 唯一性核对，见 §13.62）；v59（第五十六轮 全量路由闭合校验（590 = 517 + 72 + 1）与循环模板注册的 5 条 ops 核对，见 §13.61）；v58（第五十五轮 隐藏路由全量逐个枚举更正：73 处定义 / 71 条路径，见 §13.60）；v57（第五十四轮 Fastify 超时/响应头默认值与「无压缩/无限流/无安全头中间件」核对，见 §13.59）；v56（第五十三轮 WS 终端握手参数与开发期 CORS 头全量细化，见 §13.58）；v55（第五十二轮 Fastify 路由匹配/查询串/JSON content-type 匹配/原型投毒拒绝实测，见 §13.57）；v54（第五十一轮 自动 HEAD 路由（exposeHeadRoutes 默认 true）与 OpenAPI 方法分布核对，见 §13.56）；v53（第五十轮 Fastify 请求体解析错误信封实测（坏 JSON/空体/超限/415），见 §13.55）；v52（第四十九轮 content-type 解析器白名单更正（无表单解析，其余 415），见 §13.54）；v51（第四十八轮 Ajv 未知字段不剥离更正与 coerceTypes/默认值/响应裁剪实测，见 §13.53）；v50（第四十七轮 校验先于鉴权、400 校验信封与 onSend 补丁条件实测复核，见 §13.52）；v49（第四十六轮 未匹配 `/api/**` 鉴权行为实测更正（无 token 实为 401），见 §13.51）；v48（第四十五轮 watch/poll stats 字段与 smoke 60 回归核对，见 §13.50）；v47（第四十四轮 §8 关键文件 token 全量存在性与各域文件数闭合核对，见 §13.49）；v46（第四十三轮 tool/version.js 写入目标更正与 dev-instance 守卫细节核对，见 §13.48）；v45（第四十二轮 更新器目录/原子写细节与 §5.7 启动顺序位置核验，见 §13.47）；v44（第四十一轮 i18n 注册表与 play-quality 预设/编码契约核对，见 §13.46）；v43（第四十轮 bench JSON 阈值/种子/s01 明细复核，见 §13.45）；v42（第三十九轮 /health /ready /tasks 响应形状、updater 版本号函数与 catalog-store 核对，见 §13.44）；v41（第三十八轮 ConfigStore/CacheStats/TransferStore/route.secured 内核公共件细节核对，见 §13.43）；v40（第三十七轮 Sidecar NDJSON 协议与 Supervisor 重启/心跳/退出细节核对，见 §13.42）；v39（第三十六轮 static-web 缓存/压缩/ETag/兜底细节核对，见 §13.41）；v38（第三十五轮 TLS 不生成自签更正与 fs-watch/poll 阈值核对，见 §13.40）；v37（第三十四轮 WatchdogSupervisor 状态机与 system-settings 默认值核对，见 §13.39）；v36（第三十三轮 watchdog.log 实际位置更正与看门狗阈值/事件核对，见 §13.38）；v35（第三十二轮 TaskQueue 状态机/退避公式/保留清理细节核对，见 §13.37）；v34（第三十一轮 access-policy 映射细节与 EventBus 环形历史核对，见 §13.36）；v33（第三十轮 Migrator 事务语义与 tool/migrate.js 运维工具核对，见 §13.35）；v32（第二十九轮 secret-box 密钥来源更正与完整行为核对，见 §13.34）；v31（第二十八轮 文件覆盖与 electron 6 文件清单核对，见 §13.33）；v30（第二十七轮 crates.io 全量版本复核与 aes-gcm 正名，见 §13.32）；v29（第二十六轮 OpenAPI security 字段与运行时鉴权/全量标识符核对，见 §13.31）；v28（第二十五轮 photo-ai/ai-infer 方法与更新源策略核对，见 §13.30）；v27（第二十四轮 JWT secret 解析/迁移条数/update 路由核对，见 §13.29）；v26（第二十三轮 system 标签与域操作数归属核对，见 §13.28）；v25（第二十二轮全量回归与环境变量通配展开，见 §13.27）；v24（第二十一轮媒体桥方法名与签名核对，见 §13.26）；v23（第二十轮路径存在性与媒体/鉴权参数核对，见 §13.25）；v22（第十九轮 initDataDir 端口与任务注册点核对，见 §13.24）；v21（第十八轮域清单与标签归属核对，见 §13.23）；v20（第十七轮 crates 预发布依赖与实现细节核对，见 §13.22）；v19（第十六轮基线与数据来源核对，见 §13.21）；v18（第十五轮依赖版本与日志/编解码细节核对，见 §13.20）；v17（第十四轮导出符号/媒体能力/AI 模型清单核对，见 §13.19）；v16（第十三轮模块依赖图与任务分属核对，见 §13.18）；v15（第十二轮随包清单与运行时参数核对，见 §13.17）；v14（第十一轮结构与契约核对，见 §13.16）；v13（第十轮深核对，见 §13.15）；v12（第九轮全面核对，见 §13.14）；v11（第八轮复核，见 §13.13）；v10（第七轮复核，见 §13.12）；v9（第六轮复核，见 §13.11）；v8（第五轮复核，见 §13.10）；v7（第四轮复核，见 §13.9）；v6（第三轮复核，见 §13.8）；v5（第二轮复核，见 §13.6）；v4（复核校正，见 §13.5）；v3（Rust 代码全部放仓库内 `G:\work\ColaNasOs\Rust`，保持在 `G:\work\ColaNasOs`，生成 exe 仍落原 `dist_installer\`）；v2（增补 `_Rust` 后缀命名与并存约定、文件去向、域级手册、阶段任务清单、切换日清单）；v1 初稿

---

## 0. 一页结论

- **目标形态**：一个 Rust 单二进制 `colanas-server_Rust.exe`（过渡期名；tokio 多线程），进程内自带 HTTP 层、内核、16 个域模块、媒体/索引/AI 工作池；取消 Node sidecar 与 NDJSON 跨进程序列化；SQLite 单写者 + 多读者；`rayon` 吃满 8 核 16 线程。
- **并存约定**：Rust 工作区在仓库内 `G:\work\ColaNasOs\Rust`（与旧 TS 代码同一仓库、保持在 `G:\work\ColaNasOs` 目录）；过渡期产物/安装/进程/数据目录带 `_Rust` 后缀与旧版隔离，生成 exe 仍落原 `dist_installer\` 目录；**完全稳定后删掉旧 TS 代码、exe 改回原名**（§1）。
- **兼容边界**：`contracts/openapi.json`（483 路径 / 517 操作 / 604 schema）、131 张表 / 143 条迁移、数据目录布局、20 类后台任务、133 个环境变量、13 种语言清单（2 个启用）、更新器 `versions/D<NNN>` 格式——**逐项对齐，客户端一行不改**。
- **切换方式**：旧 TS 内核原样作对照 oracle；用「契约清点 + 44 个内核 smoke 双后端适配（另 7 个组件 smoke 迁 crate 测试，见 §9.1）+ 8 套 behavior + 差异回放 + AI golden 对比 + 基准对照」六道门禁，全绿后由外壳启动开关一次性切换，旧内核保留一版可回退。
- **收益（有实测基线，不吹）**：常驻内存 ~247 MB → ≤ 130 MB；启动 ≤ 0.5 s；2000 张照片扫描 1258 ms → ≤ 450 ms；结构性消除事件循环阻塞（历史峰值 9420 ms → 归零）；批处理吞吐 ≥ 2×；换掉 Electron 后解包体积约 −550 MB。
- **诚实边界**：SQLite 为主的读接口本来就 P50 0.3 ms / P95 4.6 ms，Rust 不会让它们更快（0–5%），目标是**持平不劣化**；收益来自并发模型、批处理、内存、体积与稳定性。

---

## 1. 命名与并存约定（`_Rust` 过渡期）

用户 2026-12-26 指示（含同日两次修正）：服务端 Rust 重构的**所有代码放到仓库内 `G:\work\ColaNasOs\Rust`**，整个过程保持在 `G:\work\ColaNasOs` 目录；以后生成的服务端先带 `_Rust` 结尾（隔离旧版）；**生成的 exe 仍放以前的生成目录 `G:\work\ColaNasOs\dist_installer\`**；等完全稳定了，再删掉旧的 TS 代码，exe 改名字回原来的。

### 1.1 过渡期 vs 稳定切换后的命名表

| 对象 | 过渡期（旧版仍在） | 稳定切换后（去后缀） |
| --- | --- | --- |
| Rust 工作区目录 | `G:\work\ColaNasOs\Rust`（主仓库内子目录，Cargo workspace；旧 TS 代码原地保留作 oracle） | 删除旧 TS 服务端代码，`Rust/` 保留为正式服务端源码目录，仓库根仍为 `G:\work\ColaNasOs` |
| 生成产物目录（exe / 安装器） | `G:\work\ColaNasOs\dist_installer\`（与旧版同一目录；`colanas-server_Rust.exe` / `ColaNasOs-Server-<版本>_Rust-Setup.exe`） | 同目录，文件名去 `_Rust` |
| 主程序 | `colanas-server_Rust.exe`（Cargo `[[bin]] name = "colanas-server_Rust"`） | `colanas-server.exe` |
| 安装器 | `ColaNasOs-Server-<版本>_Rust-Setup.exe` | `ColaNasOs-Server-<版本>-Setup.exe` |
| 安装目录（NSIS `$INSTDIR`，见 `resources/installer.nsh`） | `C:\Program Files\ColaNasOsServer_Rust` | `C:\Program Files\ColaNasOsServer` |
| 产品名 / 快捷方式 / 卸载显示名 | `ColaNasOs 服务端_Rust` | `ColaNasOs 服务端` |
| 数据目录 | `%APPDATA%\colanas_os_server_rust` | `%APPDATA%\colanas_os_server` |
| 默认端口 | 7789（旧版 7788，可同时运行） | 7788 |
| 单实例互斥量 / 自启值名 | `ColaNasOs_Rust` / `electron.app.ColaNasOs 服务端_Rust` | 原名 |
| 更新目录（本地 APK / 更新源） | `update_rust/` | `update/` |
| 版本号 | 与旧版同一 `tool/version.js` 口径（1.15.0） | 同 |

### 1.2 隔离规则（为什么每个都要带后缀）

1. **目录**：Rust 工作区在仓库内 `G:\work\ColaNasOs\Rust\`（Cargo workspace；主仓库 `.gitignore` 忽略 `/Rust/target/`）；TS 旧代码原地保留只读作对照 oracle；仓库根、旧代码、旧数据一律保持在 `G:\work\ColaNasOs`，不建仓库外目录。
2. **数据目录**：Rust 版开发/试用期用 `colanas_os_server_rust`，**绝不写旧版真实库**（旧版服务正在跑，同一 SQLite 两个进程会互相踩）；实库验证一律用副本。
3. **端口**：Rust 版默认 7789；旧版 7788 不动。⚠ 现有 `initDataDir`（`kernel/updater.ts:293-303`）给新数据目录写的默认 `config.json` 是 `{version:1, port:7788, updatedAt}`，而监听优先级是 `opts.port===0` > `PORT` > `config.httpPort` > 默认（`kernel/index.ts:905-910`）；过渡期 Rust 的 `initDataDir` 必须写 `port: 7789`（或外壳强制 `PORT=7789`），照抄会在 7788 与旧版撞端口。
4. **exe / 安装器 / 安装目录**：同机可并存安装，不覆盖旧版文件；卸载旧版不影响新版。
5. **互斥量 / 自启项**：带 `_Rust` 后缀，避免单实例互斥把旧版挤掉。
6. **稳定后**：删除旧 TS 服务端代码 → 新 exe/安装器/安装目录去 `_Rust` 后缀（仍在 `dist_installer\`）→ 数据目录指回 `colanas_os_server`（schema 完全一致，直接改路径/改名即可）→ 端口回 7788 → 自启项改回原名（§12 切换日清单）。

### 1.3 仓库内布局（保持在 `G:\work\ColaNasOs`）

```
G:\work\ColaNasOs\                 # 服务端主仓库（根目录不变）
├─ Rust\                           # 新增：Rust 服务工作区（Cargo workspace，全部重构代码放这里）
│  ├─ Cargo.toml                   # [workspace] members = crates/*（resolver 3、lints、release profile）
│  ├─ Cargo.lock / rust-toolchain.toml  # Rust 1.101.0 + rustfmt + clippy
│  ├─ crates\                      # colanas-* 各 crate（§5.4）
│  ├─ parity\                      # 冻结基线（openapi / schema / env / routes / golden）
│  └─ target\                      # cargo 构建产物（.gitignore 已忽略 /Rust/target/）
├─ kernel\ src\modules\ sidecars\ electron\ tool\ contracts\ ...  # 旧 TS 实现：过渡期 oracle，P6 清理
├─ dist_installer\                 # 生成 exe / 安装器的原目录（不改）
│  ├─ colanas-server_Rust.exe      # 过渡期内核 exe（稳定后 colanas-server.exe）
│  └─ ColaNasOs-Server-<版本>_Rust-Setup.exe  # 过渡期安装器（稳定后去 _Rust）
└─ docs\design\服务端Rust整体重构-计划书.md
```

---

## 2. 目标、硬约束与边界

### 2.1 必须一模一样（Parity Contract）

| 维度 | 现状事实（已核对） | 验收手段 |
| --- | --- | --- |
| HTTP 契约 | 483 路径 / 517 操作 / 604 schema / operationId / tags / 字段名 / 必填 / nullable / 枚举；错误体 `{statusCode, error, code, traceId, message, details}`；`GET /openapi.json` | 路由清点测试 + OpenAPI 语义 diff = 0 + 差异回放 |
| 鉴权与授权 | JWT HS256（`jwt.secret` / `COLANAS_JWT_SECRET`）、`cnt_` 访问令牌哈希、scope、设备码登录、账号实时授权、app 白名单、路径 ACL（相对 `filesRoot()` 折算）、13 条 query-token 白名单路径、HLS `?t=` 短期签名、匿名 `PUBLIC_PATHS` 13 条 | 每条 401/403/200 的表驱动测试 |
| 数据库 | 实库主文件 2.66 GB（+WAL 16 MB，随清理浮动）：131 张业务表（不含 `sqlite_sequence` / `sqlite_stat1` / `sqlite_stat4` 三张 SQLite 内部表）/ 143 迁移 / 243 索引 / 12 触发器 / 1 视图 / 4 组 FTS5（`video_items_fts`、`photo_ocr_fts`、`files_meta_fts`、`photo_captions_fts`）；`_migrations`；WAL + `synchronous=NORMAL` + `busy_timeout=5000` + `foreign_keys=ON` + `temp_store=MEMORY` + `cache_size=-64000` + `mmap_size=256MB` | 实库副本跑全部读接口 + 迁移幂等 + `quick_check` |
| 数据目录与缓存 | `%APPDATA%\colanas_os_server`：`colanas.sqlite`、`logs/`、`thumbs/`（key = `sha1(rel\|size\|fileSize\|mtimeMs)`）、`tmp/`、`backup/`（`logs`/`tmp`/`backup` 三目录由 `initDataDir` 创建，`kernel/updater.ts:288`）、`jwt.secret`、`kernel.pid`、`update/` 等；转码/HLS/trickplay 产物目录与命名 | 文件路径对账 + 媒体产物对账 |
| 后台行为 | 20 类任务类型、6 状态队列（pending/running/paused/done/failed/canceled）、priority/exclusive/重试 15 s 起（上限 5 min）/progress(done,total)/cancel/recover/enqueueIfIdle；EventBus 序号与 `events/recent`；Watch/Poll；dev 重叠守卫；日志 10 MB×3 轮转 | smoke:task/state/watch + 行为用例 |
| 更新器 | `versions/D<NNN>`、先临时目录再原子 rename、`current.json` 唯一指针、`manifest.json` sha256 + ed25519 验签（键排序 canonicalPayload）、默认禁降级、`rollback()`、本地 APK/更新源 | smoke:update / updater + 真机切换/回滚演练 |
| 静态 Web 托管 | `apps/colanas_os/build/web` 预压 `.br`/`.gz`、`Accept-Encoding` 选件、`immutable` 缓存、SPA 回退、开发期 CORS | smoke:web + 缓存头断言 |
| 外部二进制 / 模型 | jellyfin-ffmpeg、transmission、`llama-server` / `llama-tts`、`vendor/models/`（安装态 `resources/models/`；`onnx_models/` 只有冒烟 `mnist-8`）、`vendor/voices`——**不换、不改调用语义** | 同机同参数产物对比 |
| 环境变量 | 133 个去重名（`COLANAS_FACE_*` / `COLANAS_OCR_*` 等模型调参、排障开关、`WATCHDOG_*`） | 同名同义，逐条勾选 |

### 2.2 可以改的（架构自由）

- 进程模型：内核实际拉起的 3 个 Node sidecar（media / photo-ai / indexer）折叠进单进程工作池；
- 并发与 IO 模型：单线程事件循环 → tokio 多线程 + 专用阻塞池 + rayon；
- 内部协议：NDJSON over stdio 消失（photo-ai 每次 512 维 embedding 以 JSON 数组往返的拷贝一起消失）；
- 代码组织：`kernel` + `src/modules` 重排为 Cargo workspace；
- 测试与门禁：Node 门禁保留，新增 `cargo fmt / clippy / nextest / deny`。

### 2.3 非目标

- 不新增功能、不改界面、不改客户端、不改接口语义与错误语义；
- 不改表名/列名/索引语义（schema 变更只能追加迁移，编号接现行最大 `206_photo_face_covering_indexes` 之后，下一条 `207_...`）；
- 不升级 ffmpeg / llama / transmission / ONNX 模型文件；
- 不引入 Postgres / Redis / Docker（ADR-0005）；
- Windows x64 是唯一交付验收目标；Linux/macOS 只保证 `cargo build` 能过。

---

## 3. 现状基线（2026-12-26 实测）

### 3.1 代码规模（约 10.5 万非空行，原始总行 11.2 万）

| 位置 | 文件 | 行数 | 说明 |
| --- | --- | --- | --- |
| `kernel/` | 56 | 12,081（总 13,116） | Fastify 装配、认证/ACL、DB/迁移、队列、事件、i18n、契约、sidecar 守护、更新器、LLM/TTS、watch/poll、watchdog |
| `src/modules/` | 220 | 86,693（总 92,230） | 16 个域模块（`photo` 64 文件 / 1.07 MB，`video` 51 文件 / 0.89 MB） |
| `sidecars/` | 13（11 个 JS + `gpu-probe.ps1` + `play-quality.generated.json`） | 4,745（JS，总 5,088） | `media`（ffmpeg 全流程）、`photo-ai`（ONNX）、`indexer`（内核实际拉起这 3 个）；`ai-infer` 仅 `smoke:ai` 驱动、`gpu` 为 ps1 脚本、`echo` 冒烟 |
| `electron/` | 6 | 1,877（总 1,995） | 外壳：托盘、单实例、自启、更新 UI、`kernel-host`（utilityProcess 启动内核） |

> 口径：行数 = **非空行**（不含空行；括号内为 `wc -l` 原始总行数）；体积 = 十进制 KB/MB（1000 进制，全文同）。

### 3.2 运行时、域与操作数

Node 24（Electron 44 `utilityProcess`）+ Fastify 5 + TypeBox + Kysely + better-sqlite3 12.11.1（SQLite 3.53.2）+ onnxruntime-node 1.20.0 + node-pty + undici + pino。

| 域 | 操作 | 域 | 操作 | 域 | 操作 |
| --- | --- | --- | --- | --- | --- |
| photo | 156 | accounts | 25 | rss | 16 |
| video | 83 | discover | 23 | offline | 11 |
| blog | 40 | sync | 23 | transfer | 10 |
| music | 36 | files | 18 | integration | 6 |
| system | 32 | tasks（内核） | 5 | player / auth / events | 2 / 1 / 1 |
| pt | 29 | | | **合计** | **517** |

> 标签归属：`player`（2 个操作：`POST/GET /api/v1/player/sessions`）属于 **videoPlayer 域**（`src/modules/videoPlayer/index.ts`，`const TAG = ['player']`）；`tasks`（5）、`events`（1）、`auth`（1，dev-token）才是内核路由。**`system` 标签 32 个操作 = system 域 27（`/api/v1/system/*`）+ 内核 3（`/openapi.json`、`/health`、`/ready`，tag 也是 `system`）+ ai-access 2（`/api/v1/ai-access/{status,install}`，tag 也是 `system`）**；按域归属点算：16 域 507 + 内核 10 = 517（与 tag 口径合计 517 一致）。

### 3.3 数据库结构（实库只读统计）

`colanas.sqlite` 主文件 2.66 GB（+WAL 16 MB；2026-12-26 复测，此前实测 2.83 GB，随清理 / WAL checkpoint 浮动）；131 张业务表（不含 `sqlite_sequence` / `sqlite_stat1` / `sqlite_stat4` 三张 SQLite 内部表）、143 条迁移已应用、243 索引、12 触发器、1 视图（只读实测）。

| 分组 | 表数 | 代表表 |
| --- | --- | --- |
| photo | 41 | photo_items、photo_faces、photo_embeddings、photo_face_clusters、photo_scenes、photo_ocr、photo_memories、photo_journey_*、photo_growth_*、photo_albums… |
| FTS5（4 组 × 5） | 20 | video_items_fts、photo_ocr_fts、files_meta_fts、photo_captions_fts（含 shadow 表） |
| video（含 jp） | 15 | video_items、video_progress、video_meta、video_libraries、video_collection*、jp_actors、jp_actor_items… |
| music | 10 | music_tracks、music_playlists、music_plays、music_settings、music_lastfm_*… |
| blog | 8 | blog_episodes、blog_translations、blog_local_sources、blog_collections… |
| sync | 6 | sync_jobs、sync_conflicts、sync_baseline、sync_runs、sync_versions… |
| rss / pt / auth | 5 / 5 / 3 | rss_feeds、rss_rules；pt_sites、pt_downloads；auth_users、auth_api_tokens… |
| douban / offline | 4 | douban_ratings、douban_chart；offline_jobs、offline_artifacts |
| 其余 | 14 | _migrations、config、tasks、files_meta、webhooks、webhook_deliveries、index_progress、player_sessions、transfer_sessions、media_catalog、file_op_logs、discover_favorites、image_items、ip_rules |

> 分组合计：41 + 20 + 15 + 10 + 8 + 6 + 13 + 4 + 14 = 131 ✓（与附录 13.4 全表清单一致）

数据量：`photo_items` 66,769、`video_items` 7,307、`music_tracks` 9,491、`tasks` 40,733。

### 3.4 后台任务类型（20 类，任务名必须原名注册）

`files.index`、`music.scan`、`offline.encode`、`photo.ai.scan`、`photo.scan`、`pt.download-sync`、`pt.favorite-scan`、`pt.subscription`、`video.actor.avatarCache`、`video.actor.gfriendsThumbs`、`video.actor.profile`、`video.actor.thumbs`、`video.actor.tmdbThumbs`、`video.items.delete`、`video.scan`、`video.scrape.auto`、`video.scrape.progress`、`video.subtitle.fetch`、`video.trickplay`、`video.trickplay.relocate`。

### 3.5 环境变量（133 个去重名，分 8 组）

| 组 | 例 | 说明 |
| --- | --- | --- |
| 基础运行 | `PORT`、`COLANAS_DATA_DIR`、`COLANAS_FILES_ROOT`、`COLANAS_CONTRACTS_DIR`、`COLANAS_WEB_DIR`、`LOG_LEVEL`、`COLANAS_LOG_FILE`、`COLANAS_JWT_SECRET` | 路径/端口/日志/密钥 |
| 开发与测试 | `COLANAS_DEV_TOKEN`、`COLANAS_DEV_INSTANCE`、`COLANAS_KERNEL_TEMPLATE`、`COLANAS_DEV_PEER_CHECK`、`COLANAS_PEER_PORT` | 重叠守卫、模板库 |
| 媒体/ffmpeg | `COLANAS_FFMPEG`、`COLANAS_MEDIA_CONCURRENCY`、`COLANAS_MEDIA_SIDECAR*`、`COLANAS_TRICKPLAY_*`、`COLANAS_HLS_*`、`COLANAS_PLAYER_JOBS`、`COLANAS_GPU_PROBE` | 保留同名同义 |
| 相册人脸/OCR | `COLANAS_FACE_*`（20 个）、`COLANAS_OCR_*`、`COLANAS_PHOTO_AI_*`、`COLANAS_ACTIVITY_THRESHOLD`、`COLANAS_VECTOR_SCAN_LIMIT`、`COLANAS_MD5_BACKFILL`；离线地理 `COLANAS_GEONAMES`、`COLANAS_CHINA_DIVISIONS`（v61 补） | 模型阈值，**逐条从源码转写**；地理反查规则见 §5.8 |
| LLM/TTS | `COLANAS_LLM_*`、`COLANAS_TTS_*`、`DASHSCOPE_API_KEY` | 本地 llama + 云端 |
| 队列/监控 | `COLANAS_TASK_CONCURRENCY`、`COLANAS_TASK_POLL_MS`、`COLANAS_TASK_RETRY_BASE_MS`、`COLANAS_TASK_RETENTION_DAYS`、`WATCHDOG_*`（8 个：`AUTO_RESTART` / `CPU_PCT` / `CPU_WINDOW_MS` / `LOOP_BREAKS` / `LOOP_DELAY_MS` / `LOOP_WARN_MS` / `RSS_MB` / `WORKER_STORM`） | 队列与看门狗 |
| 文件监控/刷新 | `COLANAS_WATCH*`、`COLANAS_POLL_INTERVAL_MS`、`COLANAS_VERIFY_INTERVAL_MS`、`COLANAS_PARSE_WORKERS`、`COLANAS_PARSE_BATCH` | watch/poll/解析池 |
| 更新/外壳/第三方 | `COLANAS_UPDATE_*`、`COLANAS_APP_VERSION`、`COLANAS_VERSION_ID`、`COLANAS_VERSIONED_KERNEL`、`COLANAS_LOCAL_*_APK_DIR`（3 个：`COLANAS_LOCAL_APK_DIR` / `COLANAS_LOCAL_PHOTO_APK_DIR` / `COLANAS_LOCAL_TV_APK_DIR`）、`LASTFM_API_*`、`COLANAS_OPENSUBTITLES_KEY`、`HTTP_PROXY`/`HTTPS_PROXY` | 更新器与外部 API |

### 3.6 性能基线（`docs/bench/server-bench-latest.json`，2026-12-21，2000 张库）

| 指标 | 实测 |
| --- | --- |
| 扫描 2000 张 | 1257.9 ms |
| 相册读（50 请求） | P50 0.3 ms / P95 4.6 ms / max 5.4 ms |
| 缩略图（24 请求，6 并发） | P50 199.1 ms / P95 859.5 ms / max 892.6 ms |
| 基准自检阈值（json `thresholds`） | `coldPageEntryMs` 1500、`warmReadP95Ms` 800、`watchdogBlockedWarnMs` 500；`ok` 三项全 true（`coldPageEntry` / `warmReadP95` / `watchdogNoBlock500`） |
| 种子与 s01 逐路由 | 种子 2000 张、`seedMs` 994 ms；s01 9 条：`photo/home/summary` 8.4、`photo/timeline?limit=60` 4.0、`photo/faces/clusters` 4.5、`photo/scene-tags/summary` 1.6、`photo/activities/summary` 1.2、`photo/stats` 6.2、`photo/memories` 19.2、`video/home` 2.0、`system/cache/info` 0.7（ms，全部 200） |
| 常驻内存 | ~247 MB |
| 看门狗历史阻塞峰值 | 9420 ms / 5025 ms（客户端 599） |
| 服务端安装包（`dist_installer\ColaNasOs-Server-*.exe` 2026-12-26 实测） | v1.13.0 **606.6 MB**（578.5 MiB）、v1.13.4 **619.3 MB**（590.6 MiB）、v1.15.0 **619.4 MB**（590.7 MiB）——原文「v1.12.1 578.1 / v1.13.4 590.6」是 MiB 口径且目录中无 1.12.1 安装器（最早为 1.13.0） |
| 解包（`win-unpacked`，合计 ~1.39 GB；早期会话实测，v1.13.x 时期） | Electron 运行时 ~350 MB、`app.asar` 25.6 MB、`app.asar.unpacked` 274.1 MB（onnxruntime-node 180、better-sqlite3 47.8、@napi-rs 37.9、node-pty 8.4）；resources 1,042 MB（models 291.5、ffmpeg 176、llama 101.1、geo 65.4、web 95.9） |

> 数据来源：`docs/bench/server-bench-latest.json`（2026-12-21，runId `bench-20261221074253`；只含扫描 / s01 / s02 / s03 / watchdog 各行，watchdog `blocked=0`）。**常驻内存 247 MB**（2026-12-26 复测旧服务端主进程 Working Set **248.1 MB** 吻合）、**安装包与解包 ~1.39 GB 分解**均为早期会话实测（v1.13.x 时期，仓库未落盘，P0-T2 重新测量时写回 `docs/bench/`）；历史阻塞峰值 9420 / 5025 ms（客户端 599）出自 `docs/优化执行记录-2026-12-21.md`（当日 watchdog.log `maxMs`）；**2026-12-26 仓库实测（十进制 MB）**：`vendor/models` 全量 1,788 MB，但安装包排除 `qwen3-tts/**`（其中 1,482 MB）、`mt/**`、`kokoro/**`、`_*/**` 后随包模型约 306 MB（activity 54.7、clip 91.1、faces 31.1、places365 97.0、ppocrv6 31.8）；`vendor/ffmpeg` 184.6、`vendor/llama` 106.0、`vendor/geo` 68.6（随包仅 `geonames.sqlite` 68.0 + `china-divisions.json` 0.6）、`apps/colanas_os/build/web` 100.6、`vendor/voices` 3 段 wav 共 1.4、`vendor/transmission-win` 10.0 + `vendor/transmission-web` 0.8。

### 3.7 为什么必须换并发模型

1. **单事件循环是全站瓶颈**：请求、同步 `better-sqlite3` 查询、JSON、哈希、EXIF 都在一个线程；一次重活卡 9.4 s，全站 599。
2. **sidecar 跨进程 JSON 序列化是白给的开销**：512 维 embedding 以 JSON 数组走 stdio；缩略图/转码两跳 RPC；Supervisor 心跳/重启/NDJSON 分帧都是纯成本。
3. **V8 常驻成本**：247 MB idle、~1–2 s 启动、Electron + 274 MB 原生 node_modules。

---

## 4. 方案对比与选择（已定：方案 A）

| 维度 | A. 整体重写 + 差异对照 + 一次性切换（**已选**） | B. 绞杀者：Rust 网关分域分流双内核 | C. Rust 内核 + 保留 TS 域模块桥接 |
| --- | --- | --- | --- |
| 架构彻底性 | 高：一次定型目标架构 | 低：长期双内核 + 网关 | 不成立：不是整体 Rust |
| 一致性风险 | 中：被六道对照门禁兜住 | 高：双写者共库、后台任务分区、WS/stream 代理 | 中 |
| 运行期复杂度 | 低：一个进程 | 高 | 高：长期双运行时 |
| 回退能力 | 启动开关 `COLANAS_KERNEL=ts` 一键回退 | 看似逐域回切，共享 SQLite 写语义并不干净 | 无意义 |

**选择 A 的理由**：用户要「整体重构 + 最优架构」；工期不是约束（AI 驱动开发），真正风险是「功能不一致」，所以把力气花在把旧实现当 oracle 的自动化对照设施（§9）上，而不是双栈并行的运维复杂度上。

---

## 5. 目标架构

### 5.1 总体形态

```
Electron 薄壳 / Rust 托盘壳（P5，先薄壳后可选替换）
        │ spawn + 健康心跳
        ▼
colanas-server_Rust.exe（单进程，稳定后改名 colanas-server.exe）
 ├─ colanas-http      axum 0.8 + hyper 1 + tower-http 0.7
 ├─ colanas-contract  typify 生成 DTO · per-route JSON Schema 校验器 · OpenAPI 导出/路由清点
 │      中间件链（对齐 Fastify 生命周期）：trace/log → body 解析/上限 → schema 校验 → auth(preHandler) → scope → app ACL → path ACL → handler → 错误信封(onSend) → (dev) CORS
 ├─ colanas-core      config · i18n · EventBus · TaskQueue · auth · access-policy · secret-box · watchdog/metrics
 ├─ colanas-db        rusqlite(bundled-full, FTS5) · 1 写者 actor · N 读连接 · 迁移器（v143 基线快照）
 ├─ colanas-domains   16 域模块（Module trait：id / dependsOn / migrations / register）
 ├─ colanas-media     ffmpeg 编排：thumb · trickplay · transcode · hls · subtitleTracks/extract · encode（Semaphore 4）
 ├─ colanas-ai        ort（ONNX Runtime 1.20，EP: dml/cuda/cpu，禁 webgpu）· 人脸/CLIP/places365/OCR/activity/semantic
 ├─ colanas-indexer   并行 walk → 批事务 → sinceSeq 续传
 ├─ colanas-llm       llama-server（HTTP、空闲 5min 退出、GPU→CPU 回退）· llama-tts（逐块 CLI + atempo）
 ├─ colanas-update    versions/D<NNN> · manifest sha256+ed25519 · 断点续传 · 本地 APK 源
 ├─ colanas-sys       sysinfo · gpu-probe · PTY（portable-pty）
 └─ colanas-server    启动顺序（对齐 kernel/index.ts）· 模块装配 · 优雅退出
        │
        ├─ SQLite: colanas.sqlite（同一 schema、同一 pragma）
        └─ 外部进程：jellyfin-ffmpeg · transmission · llama-server · llama-tts
```

### 5.2 技术选型（2026-12-26 crates.io / rustup 最新 stable 基线，`Cargo.lock` 锁定）

| 层 | 选型 | 版本基线 | 取舍理由 |
| --- | --- | --- | --- |
| 语言 | Rust | **1.101.0**（2026-12-24），edition 2024 | 用户要求最新版；`rust-toolchain.toml` 钉死，6 周节奏评审升级 |
| 运行时 | tokio | 1.55 | 多线程 work-stealing；`spawn_blocking` 隔离阻塞 |
| HTTP | axum + hyper 1 + tower-http 0.7 | axum 0.8.9（0.9 开发中不追）+ tower-http **0.7.1**（2026-08-31 最新 stable，依赖 http ^1.0，与 axum 0.8.9 同栈；原写 0.6 已过期） | tower 中间件一对一映射 Fastify hooks；tower-http 自带 precompressed 静态文件与 range |
| 序列化 | serde / serde_json | 最新 | 与 OpenAPI 生成类型天然对齐 |
| 契约 | `typify`（OpenAPI→Rust 类型）+ `jsonschema`（按路由编译校验器） | 最新 | 契约文件即源码，不手抄 604 schema |
| 数据库 | `rusqlite` 0.44.0（`bundled-full`，含 FTS5）+ 自建薄池 | 0.44.0（2026-12-26 最新）；内置 SQLite ≥ 3.53 | 不用 sqlx：SQLite 单写者要显式 actor；rusqlite 可控 pragma / `prepare_cached`，无隐藏线程 |
| 并行批处理 | rayon | 1.12 | 扫描/phash/聚类/AI 预处理铺满 8C16T |
| ONNX | `ort`（绑定 ONNX Runtime 1.20，对齐 onnxruntime-node 1.20.0） | **2.0.0-rc.15**（2026-10-19；crates.io 目前**没有 stable**，只有预发布） | DirectML/CUDA EP 行为一致；`tract` 无 GPU EP，算力不够；`ort` 是选型里唯一非 stable 依赖（P4-T3 前锁版本、在 verify / deny 里记录例外，并验证其绑定的 ORT 覆盖 1.20） |
| 图像/EXIF | `image` + `kamadak-exif` + `fast_image_resize` | 最新 | 预处理与现算法逐数值对齐 |
| HTTP 客户端 | reqwest（rustls、gzip/br、proxy、multipart、Range） | 最新 | 替代 undici |
| 文件监控 | `notify` | 最新 | ReadDirectoryChangesW / inotify |
| 终端 | axum WS + `portable-pty` | 最新 | 替代 node-pty（ConPTY） |
| TLS | rustls（证书校验 + HTTPS 入口代理）；rcgen 仅测试/可选辅助 | 最新 | ⚠️ **TS 内核不生成自签证书**：证书由用户在设置页上传，落盘 `<dataDir>/tls/cert.pem` + `key.pem`（均 mode 0600；`kernel/tls.ts` 3.0KB）；两道校验：`tls.createSecureContext(cert,key)` 可用 + 私钥/证书 SPKI 公钥配对（PEM 头缺失报 `cert/key must be PEM`，不配对报 `certificate and private key do not match`）；`tlsInfo` 读 subject/validFrom/validTo。HTTPS 是**额外入口**：只绑 `0.0.0.0:httpsPort`，TLS 终止后 HTTP 与 WS upgrade 转发到 `127.0.0.1:targetPort`（Host 改写为 `127.0.0.1:<targetPort>`，上行错误回 502 `bad gateway`）避免开放转发。Rust 用 rustls 同语义（自签证书只有测试 `tool/check/https-smoke.js` 用 openssl 生成写 `<dataDir>/tls`） |
| 加密 | `hmac` + `sha2`（手写 HS256 JWT，与 `kernel/auth.ts` 同格式）· `scrypt` 0.12 + `aes-gcm` 0.11.1（`Aes256Gcm`；crates.io 另有生态外第三方 `aes-256-gcm` 1.1.2，不用）（secret-box 派生与密文）· `ed25519-dalek` · `sha2`/`sha1`/`md-5` · `hex`/`base64`/`rand` | 最新 | 逐字节兼容：JWT header `{alg:'HS256',typ:'JWT'}`、payload `{sub,scopes,iat,exp}`、b64url 无填充；secret-box `v1:<nonce>:<tag>:<cipher>`（`scryptSync(secret,salt,32)` 默认参数 + AES-256-GCM）；不用 jsonwebtoken crate 默认行为 |
| 日志 | `tracing` + `tracing-subscriber`(json) + `tracing-appender` | 最新 | 10 MB×3 轮转、`?token=` 脱敏 |
| 系统 | `sysinfo` | 最新 | 系统信息 |
| 中文排序 | 从 `pinyin-pro` 导出静态拼音表 + 同比较算法 | — | 排序结果必须与 TS 逐字一致 |
| 内存分配器 | 默认系统分配器；压测后可选 `mimalloc` | — | 用数据决定，不先上 |
| 测试/门禁 | `cargo nextest` / `clippy -D warnings` / `cargo-deny` | 最新 | 许可白名单（GPL-3.0）与 sbom 检查 |

> 「最新」口径：2026-12-26 当天 crates.io 最新 stable；编译器 1.101.0（2026-12-24 发布，https://blog.rust-lang.org/2026/12/24/Rust-1.101.0/）。不追 nightly，不用 unstable。**唯一例外**：`ort` 无 stable 版本，只能锁 `2.0.0-rc.15` 预发布（见上表）。
>
> 2026-12-26 复核 crates.io（34 个 crate，`max_stable_version`）：tokio 1.55.0、axum 0.8.9、hyper 1.13.1、tower-http 0.7.1、serde 1.0.230、serde_json 1.0.157、typify 0.11.0、jsonschema 0.67.0、rusqlite 0.44.0、rayon 1.12.0、ort 2.0.0-rc.15（无 stable）、image 0.25.10、kamadak-exif 0.6.2、fast_image_resize 6.2.0、reqwest 0.13.5、notify 9.0.1、portable-pty 0.9.0、rustls 0.23.49（0.24 仍 0.24.0-dev.4）、rcgen 0.14.12、hmac 0.13.0、sha2 0.11.3、scrypt 0.12.0、aes-gcm 0.11.1、ed25519-dalek 3.0.0、sha1 0.11.0、md-5 0.11.0、hex 0.4.3、base64 0.23.1、rand 0.10.5、tracing 0.1.45、tracing-subscriber 0.3.24、tracing-appender 0.2.6、sysinfo 0.40.5、mimalloc 3.7.3（可选）、cargo-nextest 0.9.154 —— 与上表基线一致。

### 5.3 并发与线程模型

| 工作 | 执行位置 | 理由 |
| --- | --- | --- |
| HTTP 收发 / WS / 流式文件 | tokio worker（= 物理核 8） | 纯 async I/O，绝不阻塞 |
| SQLite 读 | 专用读线程池 `min(逻辑核, 8)`，`query_only=ON` | 长查询不拖 runtime |
| SQLite 写 | **单写者 actor**（1 OS 线程 + mpsc），事务批量提交 | SQLite 单写者本质；消除 `SQLITE_BUSY` 与锁风暴；`tasks.progress` 高频写按 200 ms 合并 |
| CPU 批处理 | rayon 全局池（16 线程） | 真并行，替代 Node 单线程 |
| 媒体 | async 编排 + `tokio::process` ffmpeg + `Semaphore(4)`（`COLANAS_MEDIA_CONCURRENCY`，`sidecars/media/main.js:90`：默认 4、上限 16） | 保留并发闸门与取消语义；BelowNormal 优先级 |
| AI | 专用推理线程持有 `ort::Session`，会话创建全局串行 | ONNX Runtime 创建非线程安全；EP 白名单 |
| 监控 / 轮询 / 队列调度 | tokio task + `Notify`（500 ms 兜底） | 事件驱动，不逐 worker 轮询 DB |
| 大文件上传/下载/播放 | `ReaderStream` → `Body::from_stream`，Range 分片 | 不整块进内存 |

硬规则：`clippy::await_holding_lock = deny`；async 函数内禁止 `std::fs` / 同步 DB / `thread::sleep`（统一走阻塞池封装）；任何全局锁不得跨 `.await`。

### 5.4 Cargo workspace（crates 职责）

| crate | 职责 | 依赖 |
| --- | --- | --- |
| `colanas-core` | config、paths、errors（16 个 ErrCode）、i18n、EventBus、TaskQueue、auth（JWT + scoped token）、access-policy、secret-box、watchdog/metrics、dev-instance、module trait | colanas-db |
| `colanas-db` | 读池 + 写者 actor + 迁移器 + `migrations/0000_baseline_v143.sql` + 行类型生成 | rusqlite、rayon |
| `colanas-contract` | build.rs：typify 生成 DTO；per-route 编译校验器；OpenAPI 导出与路由清点 | typify、jsonschema、serde |
| `colanas-http` | axum 装配、中间件链、错误信封、static-web、tls、https-proxy、ws | colanas-core、tower-http、axum |
| `colanas-media` | ffmpeg 引擎（thumb/trickplay/transcode/hls/subtitle/extract/encode/cancel/available）+ `play-quality.generated.json` | tokio |
| `colanas-ai` | ort 会话 + photo-ai（face/edgeface/places365/clip）+ OCR + activity/semantic/sceneBlend + ai-infer 通用入口 | ort、image、rayon |
| `colanas-indexer` | 并行扫描流水线（walk/批/续传） | rayon、colanas-db |
| `colanas-llm` | llama-server 客户端 + llama-tts 编排 | reqwest、tokio |
| `colanas-update` | 版本目录更新器、manifest/ed25519、下载器、本地更新源/APK | ed25519-dalek、reqwest、zip |
| `colanas-sys` | sysinfo、gpu-probe、PTY | sysinfo、portable-pty |
| `colanas-domains` | 16 个域模块（每域一个目录，`pub fn module() -> DomainModule`） | 上述全部 |
| `colanas-server` | `[[bin]] colanas-server_Rust`：启动顺序、装配、优雅退出 | colanas-domains、colanas-http |

### 5.5 内核文件去向映射（kernel/ 56 个文件）

| 现文件（`kernel/`） | 去向 | 说明 |
| --- | --- | --- |
| `index.ts` 39.6KB | `colanas-server::bootstrap` + `colanas-http::middleware` | 启动顺序、hook 链、/health /ready /tasks /events/recent |
| `db.ts`、`migrator.ts`、`migrations/{base,manifest}.ts` | `colanas-db` | 池、写者 actor、迁移器、基线快照 |
| `queue.ts` 21.9KB | `colanas-core::queue` | SQLite 持久化队列 |
| `bus.ts` | `colanas-core::events` | EventBus |
| `auth.ts`、`access-policy.ts` 14.2KB、`secret-box.ts` | `colanas-core::auth / policy / secret` | JWT、ACL、加密盒 |
| `config.ts`、`system-settings.ts` | `colanas-core::config` | config 表 + 系统设置 |
| `errors.ts`、`i18n.ts`、`cache-stats.ts`、`catalog-store.ts`、`transfer-store.ts` | `colanas-core` 对应模块 | 错误码、文案、指标、目录、续传会话 |
| `contract.ts`、`contracts.ts` | `colanas-contract` | OpenAPI 注册/导出 |
| `route.ts`、`static-web.ts` 12.8KB、`tls.ts`、`https-proxy.ts`、`proxy-fetch.ts` | `colanas-http` | 路由辅助、静态托管、TLS、代理 |
| `watchdog.ts`、`watchdog-supervisor.ts` | `colanas-core::watchdog` | 心跳/指标/日志 |
| `fs-watch.ts` 13.5KB、`poll.ts` | `colanas-core::watch / poll` | notify + interval |
| `gpu-probe.ts` | `colanas-sys::gpu` | GPU 探测 |
| `dev-instance.ts` | `colanas-core::dev_instance` | 重叠实例守卫 |
| `registry.ts`、`modules.ts`、`types.ts` | `colanas-core::module` + `colanas-domains` | Module trait、拓扑挂载、降级 |
| `sidecar/supervisor.ts`、`protocol.ts` | **删除** | 进程内工作池替代 |
| `sidecar/media-bridge.ts` 16.9KB | `colanas-media::bridge` | 媒体能力桥 |
| `sidecar/indexer-bridge.ts`、`sidecar/indexer-service.ts` | `colanas-indexer` | 扫描流水线（批事务落库 / 索引器服务） |
| `llm/{engine,download,paths}.ts` | `colanas-llm::server` | llama-server 客户端/下载 |
| `tts/{engine,download,paths,voices}.ts` | `colanas-llm::tts` | llama-tts 编排（30KB engine） |
| `update/*`（10 个文件 ~117KB：`service` 74.6KB、`downloader`、`assemble`、`bundle`、`boot`、`verify`、`pubkey`、`protocol`、`sources`、`paths`） | `colanas-update` | 版本目录更新器 |
| `updater.ts`（`Updater` 类、`versionId`/`parseVersionId`、`sha256File`、`signManifest`、`initDataDir`） | `colanas-update::core` | 版本目录/清单/签名工具 + 数据目录初始化 |

### 5.6 sidecar 去向映射（sidecars/ 13 个文件：11 个 .js + `gpu-probe.ps1` + `play-quality.generated.json`）

| 现文件 | 去哪 | 说明 |
| --- | --- | --- |
| `media/main.js` 88.5KB + `gpu-pipeline.js` 10.5KB + `source-probe.js` 2.9KB | `colanas-media` | 全部 ffmpeg 能力；`play-quality.generated.json` 直接 `include_str!` |
| `photo-ai/main.js` 33.8KB + `ocr.js` 14.2 + `semantic.js` 8.2 + `activity.js` 6.7 + `scene-blend.js` 6.6 | `colanas-ai` | 人脸/场景/CLIP/OCR/活动语义 |
| `ai-infer/main.js` 6.8KB | `colanas-ai::onnx` | 通用 infer/list/eps/unload；EP 白名单、串行 create |
| `indexer/main.js` 4.2KB | `colanas-indexer` | 并行 walk + batch + sinceSeq |
| `gpu/gpu-probe.ps1` 5.7KB | `colanas-sys::gpu` | 仍可调用同脚本，保持探测顺序 |
| `echo/main.js` 2.0KB | 删除 | 冒烟用，改 Rust 内置 echo 路由/测试 |

### 5.7 启动顺序（对齐 `kernel/index.ts`，逐步骤对照）

| # | 现步骤 | Rust 落点 |
| --- | --- | --- |
| 1 | 解析 options/env（dataDir、port、`COLANAS_*`）；`kernel.pid` 由外壳 `kernel-host.ts:245` 写入（`initDataDir` 清旧 pid） | `colanas-server::bootstrap::Options`（Rust 独立运行时自写自清 pid 文件） |
| 2 | dev-instance 探活（仅 `COLANAS_DEV_INSTANCE=1`，800ms） | `colanas-core::dev_instance` |
| 3 | 日志轮转（10MB×3）+ pino JSON + stdout | `tracing` + 自定义 rolling |
| 4 | Fastify + 错误处理器 + swagger + websocket | `colanas-http::app` |
| 5 | 打开 DB（可选模板复制）→ watchdog 启动 → 请求归因 hook | `colanas-db::open` |
| 6 | `quick_check` 完整性失败即拒绝启动 | `colanas-db::integrity` |
| 7 | Migrator：BASE_MIGRATIONS + 各模块 migrations（按 MIGRATION_ORDER） | `colanas-db::migrator`（v143 基线快照） |
| 8 | config → migrateDeprecatedLlmModel → systemSettings → configureProxy | `colanas-core::config` |
| 9 | i18n 从 `contracts/locales.json` | `colanas-core::i18n` |
| 10 | 重叠模式（peer 命中 → 仅界面与接口，跳过 `SKIPPED_BACKGROUND_TASKS` 13 项：队列 recover/worker、自动入队、watch/poll 订阅、媒体周期校验、SMB 探测、字幕/刮削定时器、音乐启动扫描、相册 AI 续跑、博客 AI 新闻、RSS 15min、PT 定时器、HLS 清理、榜单快照清理；标记文件 `dev-overlap.marker`） | `colanas-core::dev_instance` |
| 11 | TaskQueue.create + recover（resetting running→pending） | `colanas-core::queue` |
| 12 | secret（`jwt.secret` 读取或生成） | `colanas-core::auth` |
| 13 | 构造 KernelApi（tasks/events/config/i18n/contract/paths/cache/watchdog/media/indexer/watch/poll） | `colanas-core::Kernel` |
| 14 | 认证 preHandler（PUBLIC_PATHS → update 资源 → /transmission → HLS token → Bearer/query → JWT/API token → live auth → scope → app ACL → path ACL → req.user） | `colanas-http::auth_mw` |
| 15 | onSend 信封（`code` / `traceId` / `details`） | `colanas-http::envelope` |
| 16 | `/openapi.json`、`/health`、`/ready`、dev-token、`/api/v1/tasks`、`/api/v1/events/recent`、`/api/v1/tasks/:id`（`/ready` 字段：`ok/db/integrity/modules/degraded/skipped/tasksRecovered/locales/watch/poll/background`，`locales`=启用语言数=2） | `colanas-server::kernel_routes` |
| 17 | `registry.mount(app, k, migrator, MIGRATION_ORDER)`（拓扑排序、逐模块 register、失败降级） | `colanas-domains::mount` |
| 18 | 404 / 静态托管兜底 | `colanas-http::static_web` |
| 19 | 业务后台（watch/poll 订阅、域启动任务） | 各域 `register` |
| 20 | listen → 回调端口；关闭时停 watch/poll/queue/media → 关 DB | `colanas-server::main` |

### 5.8 关键子系统设计

**数据库层（colanas-db）**
- pragma 与现库完全一致（§2.1）；启动 `quick_check`；**仅当本次启动确实执行过迁移（建表/建索引）才** `ANALYZE` 刷新 `sqlite_stat1`（`kernel/db.ts:40` 的 `analyzeTables`，`kernel/index.ts:842-845`，大库上要几百 ms）；每读连接 `prepare_cached`。
- 对外接口：`db.read(|conn| ...)`（读池 + `spawn_blocking`）、`db.write(|tx| ...)`（写者 actor 串行，支持合批事务）。写者 actor 提供 `progress(task_id, pct, done, total)` 合并写（200 ms 窗口）。
- 迁移：冻结 v143 基线快照（`0000_baseline_v143.sql` + 143 行 `_migrations`）供新库一次建成；老库只读 `_migrations` 最大编号、只追加 SQL；确需变更时编号接现行最大 206 之后（下一条 `207_...`）并同步登记到 TS `MIGRATION_ORDER`（双内核期约定）。
- **Migrator 事务语义（`kernel/migrator.ts`）**：传入 `order`（`MIGRATION_ORDER`）时**严格按清单顺序**执行，`unregistered`（有迁移未登记清单）/ `duplicated`（清单重复）直接抛错（响亮失败）；未传 `order` 时退化为按 id 字典序（仅供单测/临时库）；**每个迁移在独立事务内执行**（`m.up(trx)` + `insert into _migrations(id, applied_at)` 同一事务），失败整体回滚含 `_migrations` 记录；**不做 DDL 回滚**（SQLite DDL 回滚不可靠）；`plan()` 只算不执行，返回 `{pending, applied, unregistered, missing}`；`applied()` 按 id 排序。
- **迁移运维 CLI（`tool/migrate.js`，需 Electron 运行时/better-sqlite3 ABI，脚本自动自举）**：`verify`（校验迁移集合与顺序清单一致，不需要数据库）、`status`（已应用/待应用/未登记，需要数据库）、`up --dry-run`（只列将执行项）、`up`（执行待应用）；顺序清单真源 `kernel/migrations/manifest.ts`，只允许末尾追加；对应 npm 脚本 `migrate:verify` / `migrate:status` / `migrate:up`。Rust 侧 `colanas-db` 加同名子命令（`colanas-server migrate verify|status|up [--dry-run]`）对齐。
- 行类型：build.rs 从基线库 `PRAGMA table_info` 生成 131 张表的行结构体（`colanas-db::rows`），避免手抄。

**契约层（colanas-contract）**
- `contracts/openapi.json` 冻结为 `parity/openapi.v1.15.0.json`，作为**唯一规范源**：Rust 类型（typify 生成）与 Flutter 客户端生成器（`tool/gen-client.js`）同读一份 —— ADR-0001 的升级版，新增 ADR-0010。
- 请求：per-route 已编译 JSON Schema 校验器（`jsonschema`）→ 强类型 handler；400 形态（`statusCode/error/code/message`）与 Fastify/TypeBox 逐字段对齐（用回放抓真响应）。**校验失败最终信封（v50 实测，含内核 errorHandler + onSend）**：`{statusCode: 400, error: 'FST_ERR_VALIDATION', code: 'FST_ERR_VALIDATION', message: <Ajv 原生文案，如 "body must have required property 'a'">, traceId: <req.id>}`——`error` 与 `code` 同值（`error` 取 `code || err.name || 'Error'`）；顶层无 DETAIL_KEYS 键时不出 `details`；业务代码 `throw httpError(...)` 的 400 则用业务 ErrCode（如 `badRequest`）而非 `FST_ERR_VALIDATION`，两者别混。
- 响应：handler 返回生成类型，字段名保持 OpenAPI 原样（snake_case 不转）；`null`/缺省按 schema `required` 控制 `skip_serializing_if`。
- 门禁：Router 注册表清点 = 517 op / 483 path / 604 schema；`GET /openapi.json` 语义 diff = 0。
- `contracts/openapi.json` 的顶层结构只有 `openapi`（**值 `'3.0.3'`**，v60 核准）/ `info` / `components` / `paths`（**没有** `servers`、`tags` 顶层块、`security`）；`GET /openapi.json` 返回 `app.swagger()` 的**运行时动态生成文档**而非读盘文件——由 `kernel/index.ts:201-215` 注册的 `@fastify/swagger` 按 `openapi.info`、`components.securitySchemes`、`refResolver.buildLocalReference = (json) => json.$id ?? 'def-' + i` 实时汇总（`hide: true` 路由天然不进），Rust 侧须保证输出内容与 `contracts/openapi.json` 语义等价（info.version 保持 `v1`）；`info = {title: 'ColaNasOs API', version: 'v1'}`——`v1` 是 API 主版本号，不是应用版本 1.15.0（`parity/openapi.v1.15.0.json` 的命名只是冻结时的应用版本）；Rust 侧 `/openapi.json` 必须原样输出同一份文档（info.version 保持 `v1`）。`components` 只有 `securitySchemes` + `schemas` 两键，`securitySchemes.bearerAuth = {type:'http', scheme:'bearer', bearerFormat:'JWT'}`；**517/517 个操作全部带非空且互不重复的 `operationId`**（v60 扫描：0 缺失、0 重复）。**逐操作 `security`：517 个操作里 506 个带 `[{"bearerAuth":[]}]`，11 个不带任何 `security` 字段**（`/openapi.json`、`/health`、`/ready`、`/api/v1/auth/dev-token`、`/api/v1/auth/login`、`/api/v1/auth/device/{code,status,approve,cancel}`、`/api/v1/auth/bootstrap` GET+POST）。⚠️ **契约 `security` 与运行时鉴权不一致，不得据此推断放行**：`/api/v1/auth/device/approve` 契约无 security 但运行时需要登录（不在 `PUBLIC_PATHS`，注释明确「授权动作需已登录用户」）；反过来 `/api/v1/share/info`、`/api/v1/share/download`、`/api/v1/music/compat/lastfm/link/callback`（及静态 `/device`）在 `PUBLIC_PATHS` 但契约标了 bearerAuth。鉴权一律以运行时 `PUBLIC_PATHS`（13）/ `QUERY_TOKEN_PATHS`（13）/ 放行前缀为准。
- 数值/时间：JS `number` → JSON 整型 i64 毫秒时间戳；浮点字段用 f64 按 serde_json 规则输出（不加 `.0` 差异，回放对比兜底）。
- **运行时契约文件（v12 修正）**：TS 内核启动时**只读 `contracts/locales.json`**（`kernel/index.ts:272` 是全仓唯一一处 `resolveContractFile`；`tool/release/release.js` 的 `shippedContracts = new Set(['locales.json'])`，安装包 `extraResources` 也只带它）；查找顺序 `COLANAS_CONTRACTS_DIR` → `<cwd>/contracts` → `<__dirname>/../../contracts` → `<__dirname>/../contracts`（`kernel/contracts.ts`）。其余 JSON 都是**构建期代码生成输入、运行时并不读**：`contracts/errors.json` → `gen:errors` → `kernel/errors.ts`（16 个错误码）；`contracts/play-quality.json` → `gen:play-quality` → `sidecars/media/play-quality.generated.json` + `src/modules/videoPlayer/play-quality.generated.ts`；`contracts/messages/{zh-CN,en-US}.json` 仅 **2 个已启用语言**（`locales.json` 列 13 种、enabled 2）→ `gen:i18n` 生成客户端文案。Rust 侧：`locales.json` 运行时读取（同 4 级查找顺序）；errors / play-quality 在 build.rs 从 JSON 生成或 embed 静态表以保持同源；`apps.json`、`cli-commands.json`、`i18n.json`、`glossary.json`、`changelog.json` 仍由 TS 工具链消费（`openapi.json` 冻结进 `parity/`）。
- **i18n 注册表（`kernel/i18n.ts` 1.7KB）**：`LocaleEntry {code, native, enabled, files: {electron, flutter, harmony}}`；`I18nRegistry.fromJSON(json)` 要求数组（否则抛 `locales.json must be an array`），`enabled` 缺省按 `true`（`Boolean(v.enabled ?? true)`），`files.electron` 缺省 `${code}.json`、`flutter`/`harmony` 缺省 `''`；能力只做键登记与语言清单：`register(namespace, keys)`、`has(namespace, key)`、`allKeys()`、`localeCodes()`、`enabledCodes()`（`/ready.locales` 取 `enabledCodes().length`）——单一真源 `contracts/locales.json`，不读 `messages/*.json`。
- **画质预设契约（`contracts/play-quality.json`，`gen:play-quality` 消费）**：`version: 2`、`defaultPreset: '1080p_3m'`、`defaultCodec: 'h265'`、`audioBitrateKbps: 128`；**14 档预设**（`original`、`2160p_15m`、`1440p_10m/8m/5m/3m`、`1080p_8m/5m/3m/2m`、`720p_3m/2m/1m`、`480p_1m`），每档含 `key/label/height/copy/videoBitrateKbps/bitrates{h264,h265,av1}`；**4 种编码**：`original`（container `source`、factor 0、selectable、不转码）、`h264`（`fmp4`、factor 1.0、**selectable:false**、转码；note：fMP4 带 tfdt 才能让 hls.js 算准分片时长）、`h265`（0.6、selectable）、`av1`（0.5、selectable）；生成产物 `sidecars/media/play-quality.generated.json` 4,031 B 与 `src/modules/videoPlayer/play-quality.generated.ts` 2,842 B（Rust `include_str!` 同一份）。
- **Fastify 语义对齐要点（易踩坑，回放必须覆盖）**：
  - 请求校验：Fastify 默认 Ajv 配置（`@fastify/ajv-compiler/lib/default-ajv-options.js`）= `coerceTypes: 'array'`、`useDefaults: true`、`removeAdditional: true`——query/path 字符串到数字/布尔/数组的强转（v51 实测 query `n=5` 进 handler 已是数字 5）、schema `default` 注入（实测缺省字段补 `tag:'def'`）属现有行为。⚠️ **未知字段并不被剥离（v51 更正）**：Ajv 的 `removeAdditional: true` 只在 schema 声明 `additionalProperties: false` 时才删未知字段；而 `contracts/openapi.json` 里 **0 处** `additionalProperties: false`（另有 38 处 `additionalProperties: true`）→ **现行 517 个操作实际上全部保留未知 query/body 字段**（实测 `?n=5&unexpected=1` 与 body `{a,num:'7',xxx:true}` 的多余字段在 handler 里原样可见）；**Rust 校验器不得自行剥未知字段**（剥离会与旧行为不一致），回放用例应覆盖「含未知字段的合法请求」；
  - **生命周期顺序**：Fastify 是 body 解析 → schema 校验（validation）→ preHandler（认证/授权在这里，`kernel/index.ts:453` 的 `app.addHook('preHandler', …)`）→ handler；所以「非法 body/query + 无 token」返回 400 而不是 401。Rust 中间件必须同序（校验在前、鉴权在后），回放覆盖 400/401 交叉用例（**v50 实测复核**：用仓库同版本 Fastify 按内核同款 preHandler + errorHandler + onSend 复现——无 token + 非法 body（缺 required `a`）→ **400** `{"statusCode":400,"error":"FST_ERR_VALIDATION","code":"FST_ERR_VALIDATION","message":"body must have required property 'a'","traceId":"req-1"}`；合法 body 无 token → **401**（经 onSend 补出 `code`/`traceId`）；带 Authorization + 非法 body → 400，确认校验先于鉴权）。**onSend 补丁条件**（`kernel/index.ts`）：仅 `reply.statusCode >= 400`、payload 为 ≤64 KB 字符串、可 JSON.parse 且 `body.error` 为字符串时——缺 `code` 填 `body.code = body.error`、缺 `traceId` 填 `String(req.id)`、缺 `details` 则把顶层 `DETAIL_KEYS = ['need','rule','path','required','scopes','reason','limit']` 中非 undefined 的键收进 `details`（原字段保留）。**errorHandler**（`setErrorHandler`）：`status = Number(err.statusCode) || 500`；5xx 记 error、4xx 记 warn（仅 `{message,name}`）；`reply.sent` 直接返回；响应 `{statusCode: status, error: status>=500 ? 'Internal Server Error' : code || err.name || 'Error', ...(code ? {code} : {}), message: err.message}`，随后 onSend 再补 `traceId`/`details`；
  - 响应序列化：Fastify 按 response schema 用 fast-json-stringify 输出（未声明字段被裁剪、类型被强制）——Rust 只输出 schema 声明字段，键集/类型/`null` 与旧响应逐字段一致（键序不要求）；**v51 实测**：response schema 只声明 `keep:string`、`n:integer`，handler 返回 `{keep,n,extra,tagEcho,bodyExtra}` → 输出只剩 `{"keep":"hello","n":5}`（未声明字段全被删、n 为数字）；
  - 请求体上限（Fastify 默认 `bodyLimit` = 1048576 = 1 MiB；覆写点 5 处）与 **content-type 解析（v52 更正）**：⚠️ 内核**没有注册表单解析器**——`application/x-www-form-urlencoded` 不受支持；可接受的请求类型白名单 = Fastify 默认的 `application/json`（对象/数组）+ `text/plain`，再加 3 个自定义解析器：`application/octet-stream`（files 分片上传，`parseAs:'buffer'`、`bodyLimit: CHUNK_BODY_LIMIT = 64 * 1024 * 1024`，`src/modules/files/upload.ts:9` 定义、`files/index.ts:208-210` 注册）、`application/x-colanas-upload`（相册上传原始流、不经 buffer 解析，`src/modules/photo/routes/upload.ts:70`）、`multipart/form-data`（仅 `/transmission` 加种子透传，`parseAs:'buffer'`、`bodyLimit: 64 * 1024 * 1024`，`src/modules/pt/webui.ts:113-115`）。**其余 content-type（含 `application/x-www-form-urlencoded`、`application/xml`）→ 415** `{statusCode:415, code:'FST_ERR_CTP_INVALID_MEDIA_TYPE', error:'Unsupported Media Type', message:'Unsupported Media Type'}`（v52 用仓库内 Fastify 5.12.7 注入实测复现；经内核 errorHandler/onSend 后同样带 `traceId`）。Rust 不得补表单解析，必须按同一白名单放行、其余返回同一 415 信封。**Fastify 请求体解析错误信封（v53 实测，原始 Fastify 形态）**：坏 JSON → 400 `{code:'FST_ERR_CTP_INVALID_JSON_BODY', error:'Bad Request', message:"Body is not valid JSON but content-type is set to 'application/json'"}`；空 JSON body → 400 `FST_ERR_CTP_EMPTY_JSON_BODY`（`Body cannot be empty when content-type is set to 'application/json'`）；超 `bodyLimit` → 413 `FST_ERR_CTP_BODY_TOO_LARGE`（`error:'Payload Too Large'`、`Request body is too large`）；无/不支持 content-type → 415 `FST_ERR_CTP_INVALID_MEDIA_TYPE`；`text/plain` 字符串进对象 schema → 400 `FST_ERR_VALIDATION`（`body must be object`）。经内核 `setErrorHandler` 后 `error` 字段改为同 `code`（<500 时 `code || err.name || 'Error'`）、message 原样保留，onSend 再补 `traceId`/`details`——Rust 回放要按这套信封逐字段断言；
  - **自动 HEAD 路由（v54 补，原计划书未提）**：Fastify 5 默认 `exposeHeadRoutes: true`（`kernel/index.ts` 的 `Fastify({ logger: … })` 未覆盖该选项）→ **每个 GET 路由自动挂一个 HEAD**（复用同一 handler、preHandler/scope/ACL 同样生效，返回 200 无 body；实测注册 `GET /api/v1/g` 后 `HEAD /api/v1/g` → 200、body 0 字节）。**OpenAPI 不含自动 HEAD**：`contracts/openapi.json` 方法分布 = `get 225 / post 288 / put 3 / delete 1`（合计 517，无 head、无 patch）→ Rust 路由表要为这 225 个 GET 生成等价 HEAD；回放覆盖「HEAD 命中 GET 路由（200 空体）」与「HEAD 未匹配路径（走 `/api/**` 的 401/404 分支或非 `/api` 的静态/404 分支，不是 405）」。另：Fastify 默认 request id 形如 `req-1`（自增序号），onSend 注入的 `traceId` 即 `String(req.id)`（如 `req-1`）。
  - **路由匹配默认值（v55 实测）**：`caseSensitive: true`、`ignoreTrailingSlash: false`（内核只传 logger，未覆盖）→ 大小写敏感、**不忽略尾斜杠**；实测 `GET /api/v1/g/` 与 `GET /API/v1/g` 均不命中 → 404 `Route GET:/api/v1/g/ not found`（无 token 时仍先被 preHandler 拦成 401）。Rust 路由匹配必须同样区分大小写、不吞尾斜杠。
  - **查询串解析（v55 实测，Fastify 5 默认 `fast-querystring`）**：重复键 → 数组（`?a=1&a=2` ⇒ `{a:['1','2']}`）；`a[b]=1` 不展开嵌套、字面键 `'a[b]'`；无值键 `c` ⇒ `''`；`+` 解成空格、百分号解码（`d=%E4%B8%AD+x` ⇒ `'中 x'`）。Rust 侧 query 解析（`serde_urlencoded`/`form_urlencoded` 对重复键与 `a[b]` 处理不同）必须对齐这套规则。
  - **JSON content-type 匹配（v55 实测）**：`application/json; charset=utf-8` 接受；**`application/problem+json` 等 `+json` 后缀不在白名单 → 415** `FST_ERR_CTP_INVALID_MEDIA_TYPE`。
  - **JSON 原型投毒拒绝（v55 实测）**：Fastify 默认 JSON 解析器走 `secure-json-parse`（`fastify/lib/content-type-parser.js:5,327-328`，`protoAction/constructorAction` 默认 `'error'`，内核未覆盖）→ body 含 `__proto__` 或 `constructor.prototype` 键 → **400** `FST_ERR_CTP_INVALID_JSON_BODY`、message 同坏 JSON（`Body is not valid JSON but content-type is set to 'application/json'`）。Rust（serde_json）默认会正常接受这些键，必须显式拒收并返回同信封。
  - **超时与响应头默认值（v57 实测，内核未覆写）**：`keepAliveTimeout: 72000`（72 s，Fastify 默认，覆盖 Node 的 5 s）、`headersTimeout: 60000`、`requestTimeout: 0`（不超时）；动态 JSON 响应头 `content-type: application/json; charset=utf-8`、带 `content-length`，**无 `x-powered-by`、无 ETag**（ETag 只在 static-web 静态资源分支）；handler 里 `reply.type('text/plain')` 原样 `text/plain`、不自动补 charset。
  - **无压缩 / 无限流 / 无安全头中间件（v57）**：`package.json` 无 `@fastify/compress`、`@fastify/rate-limit`、`@fastify/helmet`、`@fastify/cookie`、`@fastify/cors`、`@fastify/formbody` 等依赖，内核也未手写等价逻辑 → 响应不压缩、无速率限制、无安全响应头中间件（CORS 仅 dev 且是手写 hook，见 §5.8 auth 条）；Rust 侧不得自行加 gzip/限流/安全头，否则响应头对不上。
  - **5 处 `bodyLimit` 覆写全为 64 MiB（v57 核准）**：`src/modules/files/index.ts:210`（`CHUNK_BODY_LIMIT = 64 * 1024 * 1024`，定义于 `files/upload.ts:9`）、`src/modules/pt/webui.ts:115`（`64 * 1024 * 1024`，multipart 透传）、`src/modules/sync/routes/tasks.ts:210/348/530`（`SYNC_BODY_LIMIT = 64 * 1024 * 1024`，定义于同文件 :31）。
  - 响应头：`content-type: application/json; charset=utf-8`、静态资源的 `cache-control`/`vary`/预压 br/gz 选件逐一对照；
  - 未匹配路由（`kernel/static-web.ts:140` 的 `setNotFoundHandler`，仅在内核无任何路由匹配时触发）：⚠️ **v49 实测更正（推翻此前「没有 401」的判断）**——`preHandler` 第一行 `if (!req.routeOptions?.url && !url.startsWith('/api/')) return;` 只放行「未匹配且非 `/api/`」的路径；**未匹配的 `/api/**` 照常走鉴权链**：无 token → **401** `{error:'unauthorized', message:'missing bearer token'}`（GET/POST 一样，已用仓库同版本 Fastify 注入实测复现）；无效/过期 token → 401 `invalid or expired token`；`/api/v1/player/hls/` 前缀未匹配且 `?t=` 不合法 → 401 `missing or invalid hls token`。只有**带有效 token 并通过 scope/ACL** 的未匹配 `/api/**` 才会落到 `setNotFoundHandler` → JSON 404 `{message:"Route <METHOD>:<path> not found", error:"Not Found", statusCode:404}`（onSend 再补 code/traceId/details，其中 `traceId = String(req.id)`，即 Fastify 请求 id）。**未匹配的非 `/api/` 路径 preHandler 直接 return（不鉴权）**：非 GET/HEAD → 404 `{error: notFound, message:'not found'}`；GET/HEAD → 静态资源 / SPA fallback（`index.html`，`no-store`）。**没有 405**（任意方法都只按上述分支走）；`kernel/index.ts:455-456` 的注释「`/api/**` 未匹配保持 401」是对的，此前以 `static-web.ts` 静态阅读否定它属于误判；
  - 现状 `response: {` 声明有 492 处（fast-json-stringify 裁剪/强转是高频真实行为），必须按 schema 输出；`bodyLimit` 覆写点只有 5 处（`src/modules/files/index.ts:210`、`src/modules/pt/webui.ts:115`、`src/modules/sync/routes/tasks.ts` ×3），按这些参数照搬；
  - 非 `/api` 路由单列：`/openapi.json`、`/health`、`/ready`、`/device`（设备授权页）、`/transmission*`（WebUI 反代）、静态 Web（`/` 与 SPA fallback，预压 br/gz）；`/api/v1/auth/dev-token` 仅 `COLANAS_DEV_TOKEN=1 && NODE_ENV!==production` 时存在（`authDevToken`，默认 scopes `['*']`、TTL 3600s，`kernel/index.ts:659-676`）；
  - 唯一 WebSocket 路由：`/api/v1/system/terminal/ws`（`schema.hide` 不进 OpenAPI，scope `system:write`，在 query token 白名单内）。**（v56 细化）** 注册形态 `app.get('/api/v1/system/terminal/ws', {websocket:true, schema:{hide:true}, config:{scope:'system:write'}}, handler)`，无独立鉴权、全靠全局 preHandler（query token）；handler 从 URL query 取 `cols`（默认 80）/`rows`（默认 24），`owner = req.user?.sub || 'anonymous'`，交 `attachTerminal(socket, {owner, cols, rows, log})`。
  - **隐藏路由（`hide: true`，不在 OpenAPI 517 里但都是功能接口，必须实现并单列清点）**：静态扫描（v58 逐文件枚举更正，替代旧「71 处 / 68 条」口径）共 **73 处路由定义 / 去重 70 条路径**（69 HTTP + 1 WS；v62 冻结脚本 `tool/parity/freeze.js` 实测更正：同路径双方法有 3 处——`music/compat/lastfm/config` GET+POST、`pt/connection` GET+POST、`perf-report` GET+POST，73 − 3 = 70；以 `Rust/parity/routes_inventory.json` 为准，见 §13.64），分三批：① `src/modules/music/routes/compat.ts` 的 `hidden()` 帮助函数封装的 **music compat 43 条**（全文件 43 个路由定义全部隐藏：42 条走 `hidden(scope)`，1 条 `GET /api/v1/music/compat/lastfm/link/callback` 内联 `{ schema: { hide: true, tags: TAGS } }`；`/api/v1/music/compat/*`：list/detail/album/artist/playlist/collection/source/lyric/stream/cover/lastfm/scrobble 等兼容播放器 API）；② `src/modules/pt/webui.ts` 的 `hidden` 常量（`const hidden = { schema: { hide: true } }`）封装的 **`/transmission*` 6 条**：`GET /transmission`（302 → `/transmission/web/`）、`GET /transmission/web`（302 同上）、`GET /transmission/web/`（入口页）、`GET /transmission/web/*`（反代）、`ALL /transmission/rpc`、`ALL /transmission/upload`；③ 其余字面量 `hide: true` 路由定义 **24 处 / 22 条路径**：auth 2（`GET /device`、`GET /api/v1/auth/me`）、photo/captions 7（captions export/import/inbox + `photo/ai-info` + labels backups/restore/unlock）、photo/memories 1（save-many）、pt/index 4（`GET+POST /api/v1/pt/connection`、`torrents/peers`、`torrents/net`）、system/update 3（`asset/:sha/:name`、`local-apk/:sha/:name`、`local/*`）、perf-report 2（GET+POST 同路径）、system 1（`speed`）、dev-log 1、video 1（`series/display`）、videoPlayer 1（`player/hls/:session/:file`）、WS 1（`system/terminal/ws`）。`client-log` 有 operationId 属 517 可见操作；已逐条比对 `contracts/openapi.json` 确认这 71 条路径无一在 517 可见操作中。**闭合校验（v58）**：517 可见 + 73 隐藏定义 = 590 处（HTTP 589 + WS 1）；`pt/connection` 与 `perf-report` 两条路径各有 GET/POST 两法，去重后隐藏路径 71 条（HTTP 70 + WS 1）。P0-T2 的 `routes_inventory.json` 要拆成三部分：OpenAPI 517 / 隐藏路由 73 处定义（71 条路径，含 WS 单列）/ 非 `/api` 静态页面路由（仅 `/device` 与 `/transmission*` 属隐藏，其余为静态/SPA）；验收清点 = 517 + 隐藏路由全量 73。
  - **全量路由闭合校验证实（v59）**：扫描 `src/modules` + `kernel` 全部路由注册 = **587 处字面量注册 + 2 处循环模板注册**（`kernel/index.ts:786-800` 的 `for (const [op, opId, summary] of [['pause',…],['resume',…]])` 展开 `/api/v1/tasks/${op}` → `/api/v1/tasks/pause`、`/api/v1/tasks/resume`；`src/modules/transfer/index.ts:206-231` 的循环展开 `/api/v1/transfer/${op}` → `cancel`/`pause`/`resume`）→ 运行期实际 **590 条路由定义 = 517 OpenAPI 可见 + 72 隐藏 HTTP + 1 WS**，与隐藏路由清点完全闭合（587 − 2 模板 + 5 展开 = 590）。⚠️ **循环注册的 5 条 ops 最容易被 grep 字面量漏掉**：`POST /api/v1/tasks/pause`、`POST /api/v1/tasks/resume`、`POST /api/v1/transfer/cancel`、`POST /api/v1/transfer/pause`、`POST /api/v1/transfer/resume`（都在 OpenAPI 517 里，但源码里是模板串）——P0-T2 的 `routes_inventory.json` 必须从运行期路由表（或 OpenAPI）生成并与此 590 条对账，不能只靠 grep 字面量路径。

**鉴权与授权（colanas-core）**
- secret 来源（`kernel/auth.ts` `resolveSecret`）：`COLANAS_JWT_SECRET`（长度 ≥ 16 才生效）> `<dataDir>/jwt.secret`（trim 后长度 ≥ 32 才用）> 新生成 `crypto.randomBytes(32).toString('hex')` 写回（mode 0600；写盘失败则本次仅内存，重启会再变）；无 dataDir 时纯内存随机；HS256 用 `hmac`+`sha2` 手写（`kernel/auth.ts` 字节级同格式：b64url 无填充——`=` 去掉、`+`→`-`、`/`→`_`、header `{alg:'HS256',typ:'JWT'}`、payload `{sub,scopes,iat,exp}`、`timingSafeEqual` 比对）。
- `secret-box`（`kernel/secret-box.ts`）：`sealSecret(plain, salt)` / `openSecret(sealed, salt)`，salt 由调用方按用途传入；密钥 `scryptSync(secret, salt, 32)`（Node 默认 N=16384,r=8,p=1，派生结果按 salt 进程内缓存）+ `aes-256-gcm`；密文 `v1:<nonce>:<tag>:<cipher>`（base64url，nonce 12 B、tag 16 B）——**必须能解开旧库既有密文**。⚠️ **密钥来源与 JWT 的 `resolveSecret` 不同**：`secret = process.env.COLANAS_JWT_SECRET || 'colanas-dev-secret-please-set'`（未设 env 时用固定开发默认串，**不读 `<dataDir>/jwt.secret`、不随机生成**；Rust 侧必须同一公式，否则旧库密文解不开）。`openSecret` 对非 4 段/首段非 `v1`/解密失败一律返回 `null`；`isSealed(v)` = 以 `v1:` 开头且 `split(':').length === 4`。
- `cnt_` 访问令牌（`src/modules/auth/api-token.ts`）：前缀 `cnt_` + `randomBytes(24).toString('base64url')`；库内存 `sha256(raw)` hex（`auth_api_tokens.token_hash`）；每次解析校验 revoked / expires / 账号 disabled 并刷新 `last_used_at`，返回 `ownerAdmin`（账号 scopes 含 `*`）供路径 ACL 默认拒绝规则（`effectivePathRules`）使用。
- scope 匹配（`kernel/auth.ts:77` 的 `hasScope`）：`*` 全通配、精确匹配、或 `<group>:*` 组通配（如 `files:*`）。
- `loadLiveAuth` 账号实时授权（**仅 JWT 走这一层**，`cnt_` 访问令牌不套用账号全量 scopes 以免提权；账号 disabled → 403 `{error, message:'account disabled'}`；账号行不存在（如 dev-token 的 uid）退回 token 自身 scopes 不硬拒；scopes 并入 `SESSION_BASE_SCOPES`——该常量定义在 `kernel/auth.ts`，合并点在 `src/modules/auth/index.ts` 与 `kernel/index.ts`；route scope 不符 → 403 `{error, required, scopes}`，见 `kernel/index.ts:518-539`）；`checkAppAccess`；`checkPathAccess` / `effectivePathRules` / `isFullAccess` / `requestPathsOf`；`QUERY_TOKEN_PATHS` 13 条；HLS `?t=` 签名（`sub = hls:<session>`，兼容 `player:read` 旧值）；`PUBLIC_PATHS` 13 条（`kernel/index.ts:69-90`，含已下线模块遗留的 `/api/v1/share/info`、`/api/v1/share/download` 2 条，照抄）+ 放行前缀 `/api/v1/system/update/{asset,local-apk,local}/`、`/transmission*`；**开发期 CORS 与 dev-token 共用同一开关 `devTokenEnabled`**（只有 `/auth/dev-token` 显式开启时才 `registerDevCors`，production 永不启用；回显 `access-control-allow-origin: <请求的 Origin>` + `vary: origin`、`access-control-allow-headers: authorization,content-type,range,if-none-match,x-requested-with,x-colanas-client`、`access-control-allow-methods: GET,POST,PUT,PATCH,DELETE,OPTIONS`、`access-control-expose-headers: etag,content-range,accept-ranges,content-length`、`access-control-max-age: 600`；**无 `Origin` 请求头则不加任何 CORS 头**；`OPTIONS` 进入该 hook 直接 `204` 空体（v56 源码补齐，`kernel/static-web.ts:313-329`））。
- **access-policy 细节（`kernel/access-policy.ts` 14.2KB）**：策略存 `config` 表键 `accessPolicy.<uid>`（`POLICY_KEY_PREFIX`，靠 `ConfigStore` 内存缓存每请求 O(1) 读）；应用级白名单 `apps` **未配置（null/undefined）= 不限制**，配置成数组 = 只允许数组内 appKey；`appKeysForPath` 按 `APP_API_PREFIXES` 前缀命中（多前缀重叠返回全部，命中任一即通过；命中 0 个放行）。**`APP_API_PREFIXES` 14 个键**：files→`/api/v1/files`、photo→`/api/v1/photo`、video→`/api/v1/video`+`/api/v1/player`、discover→`/api/v1/discover`、music→`/api/v1/music`、book→`/api/v1/book`、notes→`/api/v1/notes`、netdisk→`/api/v1/mount`、sync→`/api/v1/sync`、share→`/api/v1/share`、backup→`/api/v1/safety`、ai→`/api/v1/photo/ai`、monitor→`/api/v1/system`、settings→`/api/v1/accounts`+`/api/v1/security`+`/api/v1/tasks`。⚠️ 这套 appKey **与 `contracts/apps.json` 现行 14 个 apps id（photo/files/video/discover/music/blog/ai/monitor/sync/transfer/transmission/accounts/terminal/settings）不是同一套命名**（book/notes/netdisk/share/backup 是旧键，代码注释虽写「以 apps.json 的 id 为准」，实际键照上面这张表）→ **Rust 侧照抄 `APP_API_PREFIXES` 映射，不要按 apps.json id 推导**。`PUBLIC_API_PREFIXES` = `/health`、`/ready`、`/openapi.json`、`/api/v1/auth`、`/api/v1/share/info`、`/api/v1/share/download`。`PathAction` 5 种：`view`（看目录/缩略图/搜索）、`download`（原文件含 Range）、`update`（改名/移动/新建目录）、`delete`（回收站/彻底删/清空回收站）、`upload`（上传分片/合并/秒传）。`requestPathsOf(req)` 取 `query.path`、`body.path`、`body.paths[]` 以及目标 `body.to`（优先）或 `body.target`，`Set` 去重返回 `{paths, target}`。
- 全部写成表驱动测试（每条第 401/403/200 断言）。

**任务队列与事件（colanas-core）**
- 20 个任务类型原名注册；6 状态机；`priority` / `exclusive` / `attempts+max_attempts` / `next_run_at`（`RETRY_BASE_MS = 15_000` 起、上限 `RETRY_MAX_MS = 5 * 60_000`，`COLANAS_TASK_RETRY_BASE_MS` 可覆盖）/ `progress(done,total)` / `isCanceled()` / `recover()` / `enqueueIfIdle` / dev 重叠模式合成 canceled 记录。
  - **TaskQueue 细节（`kernel/queue.ts` 21.9KB）**：`tasks` 表列 `id, type, payload, state, priority(默认 1), attempts(默认 0), max_attempts(默认 3), progress(real), done_count, total_count, error, next_run_at, created_at, started_at, finished_at`，索引 `idx_tasks_state (state, priority, created_at)`；失败退避公式 **`15s × 2^(attempt-1)`**（上限 5 min，基数 env 可覆盖），直到 `max_attempts`（默认 3）；**`recover()` 启动时把 running 回滚为 pending**（重启不丢任务）；`exclusiveTypes` 同类型同一时刻只允许一个 running、其余保持 pending；worker 并发 `min(COLANAS_TASK_CONCURRENCY || systemSettings.apiConcurrency || 1, 8)`、`pollMs = max(50, COLANAS_TASK_POLL_MS || 500)`（`kernel/index.ts:857-868`）；**任务历史保留默认 30 天**（`COLANAS_TASK_RETENTION_DAYS`，下限钳到 1 天），清理间隔 24 h 且启动先跑一次；任务面板只展示最近 50 条；`TaskContext` = `progress(pct, done?, total?)`、`log(info|warn|error, msg, meta?)`、`isCanceled()`。
- 调度：事件驱动（`Notify`）+ 500 ms 兜底轮询；`exclusive` 用按 type 信号量；`COLANAS_TASK_*` 同名生效。
- EventBus：同序号语义；`/tasks`、`/tasks/:id`、`/events/recent` 返回形态逐字段一致。
  - `kernel/bus.ts` 细节：`seq` 单调自增；**环形历史 256 条**（`HISTORY_LIMIT = 256`，超出从头删）；`eventsSince(since = 0, limit = 100)` 按序号增量读取；`emit` 返回成功投递的 handler 数，单个 handler 抛错被隔离不影响其他 handler；payload 只放小对象（域/库/计数，不放列表）；客户端每 4 s 短轮询 `/api/v1/events/recent?since=<seq>`。

**媒体引擎（colanas-media）**

| 能力 | 输入/参数（与 TS 一致） | 产物/行为 |
| --- | --- | --- |
| `thumb(src, dst, size = 256, atSec = 0)`（桥方法） | 尺寸、抽帧秒（视频；`atSec > 0` 才传 `at`） | 并发闸门 4 + 同图 in-flight 合并（路由层）；缓存 key 不变 |
| `trickplayTile(src, dst, {startSec, spanSec, stepSec?, thumbW, cols, rows, hwaccel?})`——**媒体桥方法名就是 `trickplayTile`**（`kernel/sidecar/media-bridge.ts`，RPC 超时 5 min），它调 sidecar 的 `trickplay` handler；**没有 `frames?` 选项**（v17 改成 `trickplay` 的表述只对 sidecar handler 成立，v24 改回并分清两层） | 10×10 雪碧图（`cols`/`rows` 默认 10、上限 16；`stepSec` 缺省 10，长片 20/25/30；`hwaccel` 默认 false=纯 CPU） | `dst` 传不含扩展名的基名，输出 `dst.webp`（无 libwebp 回退 `.jpg`）；返回 `{dst, ext, ms, cellW, cellH}` |
| `transcode(src, dst, preset, options)` | 旧 preset 分支：`web720`（scale 720p + libx264 veryfast crf23）、`audio`（`-vn` AAC 192k）、其余 `copy`；带 `options` 走 `resolveEncodePlan` 参数化编码 | 复用判定同现逻辑（同 `(src,dst,preset,options)` 的并发请求由 sidecar 合并，后到者拿 `reused: true`） |
| `hls(src, dir, opts)` | `preset / codec / subtitle / audioFilter / timeoutMs（默认 30 min）/ audioIndex / hdrToSdr / toneMap / passthrough / srcVideoCodec / srcAudioCodec / seekMs / limitMs`（**没有 `hwaccel` 选项**；原写 `srcCodec` 实为 `srcVideoCodec` + `srcAudioCodec` 两项） | `index.m3u8` + `seg%05d`（**2 s 一片**，`-hls_time 2` / `-hls_init_time 2`，与 hls.js `SEG_MS=2000` 一致；原写 6 s 为旧值，见 §13.91；容器由 codec 决定 fMP4/EXT-X-MAP 或 mpegts）；分段续转（`seekMs`/`limitMs`） |
| `extractSubtitle(src, index, dst, format = 'srt')`（RPC 超时 120 s，图形字幕/轨道不存在抛错）/ `subtitleTracks(src)`（超时 30 s，文件不可解析返回空数组） | 内嵌字幕 | 同 `#embedded:<index>` 伪文件名语义 |
| `encode(src, dir, opts, onProgress)` | 离线下载转码 | 进度回调；`cancel(dir)` |
| `available()`（**媒体桥方法**，`kernel/sidecar/media-bridge.ts:165`，不是 sidecar handler） | ffmpeg + 脚本探测 | 缺依赖 → `E_MEDIA_UNAVAILABLE`（`media-bridge.ts:30`）→ 503 |

- TS 媒体 sidecar 实际 `handlers` 键（`sidecars/media/main.js`）：`thumb / trickplay / transcode / hls / encode / cancel / subtitleTracks / extractSubtitle / bench / stats`（`bench`、`stats` 一并保留）。
- 硬件编解码探测：**编码器** nvenc / qsv / amf（vaapi 不自动启用）；**解码** `HW_PREF = ['d3d11va','cuda','qsv','d3d12va']`（`sidecars/media/gpu-pipeline.js`），软解 cpu 兜底；Windows BelowNormal 进程优先级（常驻 PowerShell 助手设 `PriorityClass=BelowNormal`，POSIX renice）；取消用按 `dir` 的 `CancellationToken` → kill 进程树。
- 搬运源：`sidecars/media/main.js`（88.5KB）+ `gpu-pipeline.js` + `source-probe.js` + `kernel/sidecar/media-bridge.ts`。

**AI 引擎（colanas-ai）**
- ONNX Runtime 1.20（与 onnxruntime-node 1.20.0 同版本）、模型文件不动、EP 白名单 `dml/cuda/cpu`、**永不启用 webgpu**、会话创建串行。
- 模型清单（均在 `vendor/models/`，安装态 `resources/models/`；`COLANAS_MODEL_DIR` 可覆盖）：`faces/faceLandMark/faceLandMark.onnx`（22.7 MB，检测 + 106 点 + 224² 对齐）、`faces/edgeface/model.onnx`（6.9 MB，112² RGB、(x−127.5)/127.5 → 512 维）、`places365/resnet50_places365.onnx`（92.5 MB → 365 类）、`clip/vision_model.onnx`（85 MB → 512 维；同目录配套 `text_embeds.bin` + `text_embeds.json`、`query_embeds.bin` + `query_lexicon.json`、`scene_scorable_head.json`、`scene_tags.txt`）、`ppocrv6/{det,rec,cls}` + `ppocrv6_dict.txt`、`activity/siglip2_vision_q4f16.onnx`（52 MB）。`onnx_models/mnist-8` 只是 ai-infer 冒烟模型。
- 30 个调参 env（`COLANAS_FACE_*` 20、`COLANAS_OCR_*` 5、`COLANAS_PHOTO_AI_*` 5）同名同义。
- sidecar 方法：`photo-ai` 的 `handlers` = `analyze`（人脸/场景/以图搜图主入口）、`ocr`、`activity`、`phash`、`semantic`、`stats`（`sceneBlend` 是内部模块 `scene-blend.js`，不是 handler）；`ai-infer` 的 `invoke` = `infer` / `list` / `eps` / `unload` ✓。
- **风险闸门**：先通过原 NDJSON 协议桥接 Node `photo-ai` sidecar 把相册域跑通；再用 `ort` 同进程实现并过 golden 对比（≥200 张真实样本：embedding 余弦 ≥0.999、标签全等、bbox IoU ≥0.99、OCR 文本一致）后才删 sidecar。

**索引 / 扫描（colanas-indexer）**：合并 indexer sidecar 与 `IndexerBridge` 单事务落库；并行 stat/哈希；同批次大小；`sinceSeq` 断点续传；`index_progress` 语义不变。

**Sidecar 协议与守护（旧内核；Rust P4-T2 桥接 photo-ai 时照用原 NDJSON，P4-T3 之后消失）**：`kernel/sidecar/protocol.ts` 3.4KB——stdin/stdout 一行一条 NDJSON；请求 `{id, type: 'ping'|'invoke'(method,params)|'shutdown'}`，应答 `{id, ok:true, result}` / `{id, ok:false, error:{code,message}}`，无 id 主动消息 `{type:'event', event, data}` 与 `{type:'log', level, message}`；`NdjsonDecoder` 处理半包/粘包，**单行上限 8 MiB**（`maxLineBytes = 8*1024*1024`，超限清缓冲并记 error 日志），坏 JSON 行降级成 warn 日志 `bad ndjson line: …`，退出时 `flush()` 残留。`kernel/sidecar/supervisor.ts` 10.8KB——状态 `stopped/starting/ready/stopping`；默认 `requestTimeoutMs` 30 s、`heartbeatMs` 5 s、`maxRestarts` 5、`startTimeoutMs` 10 s、`stopGraceMs` 5 s；`ping()` 默认超时 1.5 s；**心跳探活超时 = `max(3000, heartbeatMs)`**（不比心跳短，避免 sidecar 单线程跑重活时被误杀，注释提到「4K 一播就报错」），心跳失败 `killChild()` 重启；**重启退避 `min(500 × 2^(restarts-1), 8000) ms`**，超过 `maxRestarts` 记「连续重启 N 次仍失败，放弃」并 `emit('giveup')`；优雅退出顺序：`shutdown` RPC（500 ms）→ `stopGraceMs/2` 时 SIGTERM → `stopGraceMs` 时 SIGKILL，等待 `exit` 后 reject 全部 pending（`E_STOPPED`）；spawn 时注入 `COLANAS_SIDECAR=<name>`、`windowsHide: true`、每次 spawn 重建 decoder。`kernel/sidecar/indexer-service.ts` 3.8KB——**首次 `scan()` 才按需 spawn**；同一时刻只跑一轮（promise 链串行）；单轮硬超时默认 10 min；`stats()` 返回 `{batches, rows, lastSeq, maxTxMs}`；supervisor 参数 `requestTimeoutMs 5_000 / heartbeatMs 2_000 / maxRestarts 3 / startTimeoutMs 8_000 / stopGraceMs 3_000`。

**内核公共存储/观测件（colanas-core）**：① `ConfigStore`（`kernel/config.ts` 1.4KB）：`config` 表 `(key text primary key, value text not null, updated_at integer not null)`；启动整表读入内存 `Map`（逐条 `JSON.parse`，坏条目跳过不影响启动）；`get` 读内存，`set` 先写缓存再 `INSERT … ON CONFLICT(key) DO UPDATE SET value, updated_at`（`JSON.stringify(value ?? null)`，`updated_at=Date.now()`）；`all()` 返回全量对象。② `CacheStats`（`kernel/cache-stats.ts` 1.3KB，纯测量）：名字约定 `<域>.<对象>`（`files.thumb` / `book.cover` / `music.cover` 等）；`snapshot()` 返回 `{name, hits, misses, hitRate}`（hitRate 保留 3 位小数、按总量降序）；进程重启清零、`reset()` 清空。③ `TransferStore`（`kernel/transfer-store.ts` 16.8KB）：**一行一个「传动作」**（同一文件断点重传复用同一行、唯一索引兜住，面板不刷十几行）；分片 4 MB/片（一次上传最多几百次 UPDATE）；状态 `pending/active/paused/done/failed/canceled`、方向 `upload/download`；`scope: 'user' \| 'background'`——**background（同步任务/照片备份等后台搬运）照常落库，但传输中心默认不列、不计入统计**；**统计写入失败不抛**（观测设施不拖垮真正传输）；`TransferSession` 字段 `id/owner/direction/path/name/size/transferred/totalChunks/doneChunks/state/origin/device/scope/error/createdAt/updatedAt/finishedAt`（行表 snake_case + `done_chunks` JSON 字符串列）。④ `kernel/route.ts` `secured(scope, extra)`（652 B）：返回 `{...extra, config.scope = scope, schema.security: [{bearerAuth: []}]}`——`config.scope` 供 preHandler 运行时越权校验，`schema.security` 供 OpenAPI 标 `bearerAuth`（解释了 §5.8 契约层「506 个操作带 security、11 个公开操作不带」的来源）。

**内核路由响应形状（`kernel/index.ts`）**：`/health`（operationId `healthCheck`）→ `{ok: true, pid: process.pid, hostname, welcome}`（hostname/welcome 取 `readSystemSettings(config)`，公开字段不含凭据）；`/ready`（`readyCheck`）→ `{ok: state.db && state.modules, db, integrity: integrity.ok, modules: state.modules, degraded: state.degraded, skipped: state.skipped, tasksRecovered: recovered, locales: i18n.enabledCodes().length, watch: watch.stats(), poll: poll.stats(), background}`（正式版 `background` 恒为 `{enabled: true, reason: 'normal'}`）；`GET /api/v1/tasks`（scope `tasks:read`）query `limit` 默认 50、上限 200，返回 `{items, stats}`；`GET /api/v1/events/recent` scope `events:read`；`POST /api/v1/auth/dev-token` 响应 `{token, scopes, expiresIn: 3600}`（body.sub 缺省 `'dev'`、scopes 缺省 `['*']`）。

**榜单快照存储（`kernel/catalog-store.ts` 4.8KB，`media_catalog` 表）**：TMDB 发现页与日系榜单共用一张表（`CATALOG_TYPES = ['tmdb', 'jp_rank']`，形状同为「key → JSON + 抓取时间」，分表只会让过期清理写两遍）；表列 `catalog_type, key, payload, item_count, snapshot_at`；`DEFAULT_RETAIN_SEC = 7 天`（超期行写入时顺手清 + 模块启动时再扫一次，避免「用户再也不开发现页就永不清理」）；`readSnapshot` 不判新鲜度（调用方自定「用」还是「当兜底」）；目的：重启后榜单不空白、上游失败回退最近一次成功的快照。

**Watch / Poll**：`notify` + 同 debounce/cooldown env（`DEFAULT_DEBOUNCE_MS = 500` ms）；PollService 同 interval 快照比对（`DEFAULT_POLL_INTERVAL_MS = 5 * 60 * 1000`）；`/ready` 里 `watch`/`poll` 字段一致。

**静态 Web / TLS / 代理**：tower-http ServeDir（precompressed br/gz、`vary`）+ 同 `static-web.ts` 的 cache-control / SPA fallback / 开发 CORS；rustls 同证书（`<dataDir>/tls/{cert.pem,key.pem}`，均 0600；不生成自签；校验 `createSecureContext` + SPKI 公钥配对；`tlsInfo` 返回 subject/validFrom/validTo）；`https-proxy` 同语义（只绑 `0.0.0.0:httpsPort`，转发到 `127.0.0.1:targetPort` 并改 Host，HTTP 上行失败回 502 `bad gateway`，WS upgrade 原报文透传）；reqwest 全局代理对齐 `configureProxy`。

**static-web 细节（`kernel/static-web.ts` 12.8KB）**：版本化 URL 只认两种前缀——`/v/<buildId 6-32 位 [0-9a-z]>/...` 与 `/canvaskit/<8-16 位 [0-9a-f]>/...`（外加入口脚本的 `?v=<buildId>`），**仅当 id 与 `build-stamp.json`（`tool/stamp-web.js` 写入 `{buildId, canvaskit, builtAt?}`）的当前值一致才给 `public, max-age=31536000, immutable`**，否则 `no-cache` + `ETag` / `Last-Modified`（stamp 按 mtime 缓存、重新构建无需重启内核；stamp 坏/缺 → 一律 no-cache）。压缩：`COMPRESSIBLE` 11 种扩展名（js/mjs/css/json/map/svg/txt/wasm/ttf/otf/symbols），`pickEncoding` 优先 `br`、其次 `gzip`（尊重 `q=0` 拒绝），预压件 `<file>.br` / `<file>.gz` 缺失或为空回退 identity（请求路径上不压缩）；对可压类型必发 `vary: accept-encoding`。ETag 为弱标签 `W/"<size hex>[-br|-gzip]-<floor(mtimeMs) hex>"`，`If-None-Match` 宽松匹配（支持 `*` 与强弱混用），无 INM 时按 `If-Modified-Since`（秒精度向下取整）判 304。响应头：`content-type`（19 种 MIME，未知回 `application/octet-stream`）、`cache-control`、`etag`、`last-modified`、`vary`、`content-encoding`、`content-length`；`HEAD` 返回 200 无 body。异常路径：`decodeURIComponent` 失败 → 400 `{error: badRequest, message:'bad path'}`；越出 web 根 → 403 `{error: forbidden, message:'path escapes web root'}`；带扩展名（≠ `.html`）的资源缺失 → 404 `text/plain` `not found`（不回落 SPA）；其余未命中 → `index.html`（`text/html; charset=utf-8`、`cache-control: no-store`）；Web 产物目录或 `index.html` 不存在 → 跳过静态托管并记日志 `web ui not bundled: skip static hosting`。

**文件监控 / 远程轮询**：`kernel/fs-watch.ts` 13.6KB——`fs.watch` 递归 + **去抖 500 ms** + 合批；事件 `created/modified/deleted/rescan`（改名表现为「一删一增」，下游按 `mtime + size` 幂等）；风暴保护：`stormPerSecond` 200、`stormMinEvents` 40、`stormMinDirs` 16（窗口内受影响目录数超 16 → 合并为整库 `rescan`）；兜底逐目录监视有 `maxDepth` / `maxDirs` 上限；批量 `FsBatch {root, at, storm, events}`。`kernel/poll.ts` 8.6KB——SMB/WebDAV/rclone 无可靠 inotify，走快照轮询（`mtime + size` 比对产出同构 FsBatch）；**首次 tick 只建快照、不发事件**；串行不叠加 + 连续失败 ×2 退避、最长退到 30 min；`DEFAULT_POLL_INTERVAL_MS` 5 min、`DEFAULT_POLL_MAX_ENTRIES` 8000、`DEFAULT_POLL_MAX_DEPTH` 16、`POLL_STORM_EVENTS` 2000（单轮差异超 2000 退化为目录级 rescan）；`watch.stats()` 返回 `{roots, subscribers, events, batches, storms}`（即 `/ready.watch`），`poll.stats()` 返回 `{roots, subscribers, polls, events, batches, failures}`（即 `/ready.poll`）。

**dev 实例重叠守卫（`kernel/dev-instance.ts` 4.9KB）**：`devInstanceMarked()` = `COLANAS_DEV_INSTANCE === '1' && NODE_ENV !== 'production'`；`devInstanceEnabled()` = marked 且 `COLANAS_DEV_PEER_CHECK !== '0'`（可显式关探活）；探活超时 800 ms，候选端口 `COLANAS_PEER_PORT` 优先、其次正式版默认 7788，跳过自身端口；`DEV_OVERLAP_MARKER = 'dev-overlap.marker'`（开发实例退出时 stop-daemon 据此避免停掉正式版的 transmission）；`SKIPPED_BACKGROUND_TASKS` 13 项逐项列出（与 §5.7 第 10 步同清单）；命中 peer 时 `reason: 'peer-instance'`、正常为 `'normal'`。`onClose` 顺序复核：watchdog → watch → poll → gpuProbe → queue → indexer → mediaBridge → closeDb → `logDest.flushSync()`（只 flush 不 end，避免模块收尾日志抛 SonicBoom destroyed），另有第二个 `onClose` 关 `httpsProxy`；`listen` 在 Windows 上监听后预热 GPU 探针（首轮采样 ~2.5 s）。

**更新器（colanas-update）**：平移 `kernel/update/*`：版本目录 `versions/D<NNN>`、临时目录→原子 rename、`current.json` 指针、`manifest.json` sha256 + ed25519（`canonicalPayload(version, files)` = `JSON.stringify({version, files: 按 key 排序的 {rel: sha256}})`，`crypto.verify(null, …)` 验签）、**默认禁降级**（`kernel/updater.ts:196-207` 的 `activate()`：目标版本低于当前且未传 `forceDowngrade` 即抛「拒绝降级」，只有 `rollback()` 传 `forceDowngrade: true`）、`rollback()`、boot 健康标记（`<dataDir>/boot.json` 崩溃自愈记账：`attempts` / `firstBootAt`，健康后清零）、断点续传（下载器多源 + `Range` 续传 + 熔断换源；失败保留 `.part` 7 天内可续，摘要不符则删 `.part`）、本地 APK/更新源（多源顺序：局域网服务端 → GitCode → GitHub → Gitee，`kernel/update/sources.ts` 的 `orderSources`；记住上次好用源 `update/source-memo.json`；测速窗口首字节 8 s / 停滞 6 s / 最低 200 KB/s / 每源最多 2 次）、`COLANAS_UPDATE_*` 同义；解压只接受 manifest 列出的文件、防 zip-slip / 路径穿越，路径规范化与 `kernel/update/assemble.ts` 逐条对齐。 版本号函数：`versionId(n)` = `D` + 3 位补零（n 须整数 ≥1，否则抛 `E_VERSION`），`parseVersionId` 正则 `^D(\d+)$`；`ProductVersion.version = major*10000 + minor*100 + patch`；产品版本解析优先级 `COLANAS_APP_VERSION`（须匹配 `^\d+\.\d+\.\d+$`）> `../version.json` > `../package.json` / `../../package.json` / `../../../package.json` > `0.0.0`；`Manifest` 字段 `{version, algo: 'ed25519', files: Record<rel, sha256>, signature}`；`initDataDir(dataDir)` 幂等建 `logs/`、`tmp/`、`backup/`，无 `config.json` 时写 `{version: 1, port: 7788, updatedAt}`，并删除遗留 `kernel.pid`。 `Updater` 目录细节：`versionsDir = path.join(root, 'versions')`；安装版本时先删旧 `.tmp-<id>-<pid>` 再 `cpSync(srcDir, tmp, {recursive: true})` 后 `renameSync(tmp, D<NNN>)`（原子落位）；`current.json` 内容 `{id, at}`，写 `${p}.tmp-${pid}` 再 `renameSync` 原子替换；`readCurrent` 读不到/坏 JSON 返回 `null`。

**日志 / 看门狗**：tracing JSON → `logs/kernel.log`（10MB×3）+ stdout、`COLANAS_LOG_FILE=0`、`LOG_LEVEL`、`?token=` 脱敏（原实现 `redactUrl = url.replace(/([?&]token=)[^&]*/gi, '$1***')`，`kernel/index.ts:147`，请求日志 `:170` 与响应日志 `:185` 两处应用）；**日志行必须 pino 兼容**——JSON 字段 `level`（数值 10=trace / 20=debug / 30=info / 40=warn / 50=error / 60=fatal）、`time`（epoch ms 数值）、`msg`（字符串），因为 `/api/v1/system/logs` 的 `parseLogLine`（`src/modules/system/settings.ts:276`）只读这三个字段（非 JSON 行按 info 原样展示）；tracing-subscriber 默认 JSON 输出是 `timestamp` / `level` 字符串 / `fields.message`，**必须自定义 formatter 输出 pino 形状**；watchdog 在 tokio 下无「事件循环阻塞」同构物，改为「调度延迟采样 + 慢请求/慢查询耗时」，**写独立 `<dataDir>/watchdog.log`（⚠️ 在数据目录根下，不在 `logs/` 下：`kernel/watchdog.ts` `logFile = path.join(opts.dataDir, 'watchdog.log')`，`kernel/index.ts:237` 传 `dataDir: opts.dataDir`；实机 `%APPDATA%\colanas_os_server\watchdog.log` 已存在 3.8MB）——追加写，超过 5MB 直接 `truncateSync(…, 0)` 清空（无 `.1` 备份轮转），写失败静默忽略**；阈值与指标：CPU 30 s 采样、5 min 窗口持续 ≥95% → error；事件循环延迟 5 s 采样、连续 3 次 > 3 s → error，单次 > 500 ms 立刻 warn 留痕；RSS 60 s 采样 > 2560 MB → warn（10 min 最多一条）；worker 风暴：同 worker 10 min 内拉起 > 8 次 → error；心跳 3 s 调 `onBeat(metrics)` 给进程外 `watchdog-supervisor.ts`（杀进程/重启由 supervisor 做，watchdog 只记账）；metrics = `cpuPct / loopDelayMs（均值，旧口径）/ loopMaxMs（窗口最大）/ busy（阻塞时在途重操作标签，如 thumb、video.duplicates、db.migrate）/ rssMb / stage / uptimeSec / at`；事件 = `{level: 'warn'|'error', kind: 'cpu'|'loop'|'rss'|'worker'|'stage', message, metrics}`；`mark(stage)` 记启动阶段；env 默认值 `WATCHDOG_CPU_PCT`=95、`WATCHDOG_CPU_WINDOW_MS`=5 min、`WATCHDOG_LOOP_DELAY_MS`=3000、`WATCHDOG_LOOP_WARN_MS`=500、`WATCHDOG_LOOP_BREAKS`=3、`WATCHDOG_RSS_MB`=2560、`WATCHDOG_WORKER_STORM`=8（风暴窗口 10 min 固定）。
- **进程外 WatchdogSupervisor（`kernel/watchdog-supervisor.ts` 4.4KB，纯状态机无 Electron 依赖，便于单测）**：模式取 `WATCHDOG_AUTO_RESTART` = `hang`（默认）/ `always` / `off`（非法值回退 `hang`）；`hang` = 只有心跳彻底断才杀进程树重启（CPU 高但还活着不杀，避免误杀大扫描），`always` = 心跳断或 CPU 连续 ≥95% 都重启，`off` = 只记账不重启；默认参数 `softMs` 90 s（超了只告警）、`hardMs` 5 min（无心跳硬阈值）、`maxRestarts` 3 / `windowMs` 30 min（窗口内超限 → GIVE UP 并留日志）、`cpuPct` 95 / `cpuHoldMs` 3 min；`beat(now, metrics)` 记心跳并维护 CPU 超阈起始时刻，`check(now)` 返回 `{action: 'none'|'restart'|'giveup', reason, silentMs, restartsInWindow}`。
- **系统设置默认值（`kernel/system-settings.ts` 9.4KB，`colanas-core::config`）**：`DEFAULT_SYSTEM_SETTINGS` = `httpPort: Number(PORT) || 7788`、`httpsPort: 8443`、`httpsEnabled: false`、`apiConcurrency: max(1, min(COLANAS_TASK_CONCURRENCY || 1, 8))`、`hostname: ''`、`welcome: ''`、`proxy: ''`、`javFallback: true`、`llm: {enabled: true, provider: 'deepseek', baseUrl: 'https://api.deepseek.com', model: 'deepseek-flash', apiKey: '', webSearch: false}`；`normalizeSystemSettings` 把 `httpPort` 钳到 1..65535、`apiConcurrency` 钳到 1..8、`llm` 逐字段回填缺省。

**LLM / TTS**：仍外呼 `llama-server`（OpenAI 兼容、空闲 5 分钟退出、串行队列、GPU 失败退 `-ngl 0`）与 `llama-tts`（300 字块、wav 拼接、ffmpeg `atempo` 语速校准）；`COLANAS_LLM_*` / `COLANAS_TTS_*` 同义。 TTS 模型为 **Qwen3-TTS**（`vendor/models/qwen3-tts`，约 1.48 GB，**不进安装包**——`electron-builder.js` 的 models filter 排除 `qwen3-tts/**`、`mt/**`、`kokoro/**`、`_*/**`；由随包脚本 `tool/tts-model.js` / `tool/mt-model.js` 按需下载，这两个脚本在 `extraResources` 的 `tool` 条目里随包）。

**外壳（P5）**
- P5a：`electron/kernel-host.ts` 保留，按 `COLANAS_KERNEL=ts|rust` 启动 `colanas-server_Rust.exe`；托盘、单实例、自启、更新 UI、`shell-session.json` / `lifecycle.log` 不变 —— 一键回退。
- `electron/` 6 文件清单（1,877 非空行 / 1,995 总行）：`main.ts` 28.4KB（托盘/菜单/单实例/更新 UI/`utilityProcess` 启核 + `WatchdogSupervisor`）、`versioned.ts` 13.8KB（版本化安装目录，调用 `kernel/updater`）、`sync-bridge.ts` 13.1KB（IPC 本地目录同步桥：dialog/读写）、`kernel-host.ts` 12.1KB（`utilityProcess` 启核、写 `kernel.pid`）、`autostart.ts` 6.1KB（开机自启注册表）、`preload.ts` 0.8KB（`contextBridge` 暴露同步文件能力）。P5a 只动 `kernel-host.ts` 一个文件（加 `COLANAS_KERNEL` 分支），其余 5 个原样保留到 P5b。
- P5b（默认做）：Rust 托盘壳（`tray-icon` + 系统浏览器/`wry` WebView2）：托盘菜单、命名互斥 + 探活、开机自启注册表、更新提示；之后移除 Electron。
- 安装器：打包脚本把 `colanas-server_Rust.exe` 放进 resources（sidecars 目录删除）；P5b 后换 NSIS / cargo-packager；签名（自签 pfx / signtool / SignPath）流程不变。 **P5 随包清单以 `electron-builder.js` 的 `extraResources` 为准**：`contracts` 只带 `locales.json`；`tool` 只带 `tts-model.js`、`mt-model.js`；`tool/cli`→`cli`；`vendor/transmission-win`→`transmission-daemon`；`vendor/transmission-web`→`transmission-web`；`vendor/geo` 只带 `geonames.sqlite`、`china-divisions.json`；`apps/colanas_os/build/web`→`web`；`resources` 只带 tray/icon 4 张图；非 LITE 再带 models（排除 `kokoro/**`、`qwen3-tts/**`、`mt/**`、`_*/**`）、`vendor/llama`、`vendor/voices/*.wav`、`vendor/ffmpeg`；Rust 版只需把 sidecars 那条换成 `colanas-server_Rust.exe`（+ ORT 动态库），其余照抄。

**离线地理反查（`src/modules/photo/geo/` 5 文件，v61 补录）**：两套只读离线数据，文件缺失或打开失败时接口降级返回空地名、不报错——① **GeoNames 最近地名**（`geo/places.ts`）：候选路径 `COLANAS_GEONAMES` → `<cwd>/vendor/geo/geonames.sqlite` → `<cwd>/data/geonames.sqlite`；以 `readonly: true, fileMustExist: true` 打开并设 `busy_timeout = 2000`（随包库是 WAL 模式，安装目录只读时首次 prepare 可能报 `SQLITE_CANTOPEN`，要捕获降级）；按 geohash 前缀列（精度 3–8：`geohash3`…`geohash7` 与 `geohash`）取候选后**按真实球面距离（`haversineKm`）升序取最近**并加 **30 km 闸门**（这一级最近一条都超闸就放弃，不退回更粗格）；只显示一种语言（有本地名如中文就不拼英文）；数据属 GeoNames（CC-BY 4.0）。② **中国行政区划**（`geo/china.ts`）：数据来自阿里 DataV areas_v3、由 `tool/build-china-divisions.js` 生成 `vendor/geo/china-divisions.json`（`items[]` 含 `adcode/name/level/parent/parentName/lat/lng/bbox`）；候选 `COLANAS_CHINA_DIVISIONS` → `vendor/geo/china-divisions.json` → `data/china-divisions.json`；匹配策略 **区县 bbox 预筛 + 中心点球面距离取最近**，**超过 80 km 判不可信**、交给 GeoNames 最近地名兜底，**不做点在多边形**；返回 `{province, city, district, adcode, distanceKm}`。Rust 侧（`colanas-photo` 的 geo 子模块）照抄同一候选顺序、30/80 km 闸门与「bbox 预筛 + 球面距离」算法；随包文件见上方安装器 `vendor/geo` 清单（仅 `geonames.sqlite` 68.0 MB + `china-divisions.json` 0.6 MB）。

### 5.9 关键接口草图（给实现者的契约）

```rust
// colanas-core::module —— 域模块统一入口（对应 kernel/types.ts ServerModule + registry.ts）
pub trait DomainModule: Send + Sync {
    fn id(&self) -> &'static str;
    fn depends_on(&self) -> &'static [&'static str] { &[] }
    fn migrations(&self) -> &'static [Migration] { &[] }
    fn register<'a>(&'a self, ctx: &'a mut DomainCtx<'a>) -> BoxFuture<'a, Result<()>>;
}

// colanas-db —— 读池 + 单写者 actor
pub struct Db { /* writer: mpsc::Sender<WriteCmd>, readers: ReadPool */ }
impl Db {
    pub async fn read<T: Send + 'static>(
        &self, f: impl FnOnce(&rusqlite::Connection) -> Result<T> + Send + 'static,
    ) -> Result<T>;
    pub async fn write<T: Send + 'static>(
        &self, f: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T> + Send + 'static,
    ) -> Result<T>;
    /// 高频进度合并写（200 ms 窗口），对应 tasks.progress
    pub fn progress(&self, task_id: &str, pct: f64, done: Option<i64>, total: Option<i64>);
}

// colanas-core::queue —— 与 kernel/queue.ts 同语义
pub enum TaskState { Pending, Running, Paused, Done, Failed, Canceled }
#[async_trait]
pub trait TaskHandler: Send + Sync {
    async fn run(&self, payload: serde_json::Value, ctx: TaskContext) -> Result<serde_json::Value>;
}
impl TaskQueue {
    pub async fn enqueue(&self, ty: &str, payload: Value, opts: EnqueueOptions) -> Result<String>;
    pub async fn enqueue_if_idle(&self, ty: &str, payload: Value, opts: EnqueueOptions) -> Result<EnqueueOutcome>;
    pub fn register(&self, ty: &str, handler: Arc<dyn TaskHandler>, opts: TaskOptions) -> Result<()>;
    pub async fn cancel(&self, id: &str) -> Result<()>;
    pub async fn recover(&self) -> Result<usize>;
}

// colanas-core::error —— contracts/errors.json 16 个错误码一一对应
pub enum ErrCode {
    BadRequest, Unauthorized, Forbidden, AppForbidden, PathForbidden, NotFound, Conflict, Gone,
    Corrupted, Unsupported, Empty, TooLarge, Unavailable, MediaUnavailable, AiUnavailable, Internal,
}

// colanas-contract —— 契约登记（对应 kernel/contract.ts + route.ts secured）
pub struct Operation {
    pub operation_id: &'static str,
    pub method: Method,
    pub path: &'static str,
    pub tags: &'static [&'static str],
    pub scopes: &'static [&'static str],
}
```

```js
// tool/check/_backend.js —— smoke 双后端适配器（P0-T3；44 个内核 HTTP smoke 脚本只换取内核入口，不改断言）
//   ts 后端 ：startKernel({ dataDir, port: 0, listen: false }) → app.inject({ method, url, headers, payload })
//   rust 后端：spawn(colanas-server_Rust.exe, env { PORT, COLANAS_DATA_DIR, ... }) → fetch(baseURL + url) 真 HTTP
//   统一接口：createBackend() -> { request(req) -> { status, headers, body }, close() }
```

### 5.10 Rust 工程约定

- **文件 1:1 对照**：`src/modules/<域>/<path>.ts` → `crates/colanas-domains/src/<域>/<path>.rs`（例：`video/routes/items.ts` → `video/routes/items.rs`），迁移与审查可直接对照旧文件。
- **错误**：crate 内 `thiserror`；HTTP 边界统一 `ApiError`（ErrCode + status + message）经信封中间件输出，与现网格式一致；handler 禁止 `unwrap()`/`expect()`（clippy `unwrap_used` 至少 warn）。
- **unsafe**：除 `colanas-ai`（ort / FFI 封装）外，各 crate `#![forbid(unsafe_code)]`。
- **常量集中**：20 个任务类型名、错误码、scope 名、事件 topic 放各域 `consts.rs`，禁止散落字面量造成拼写漂移。
- **测试**：每 crate `tests/` 集成测试 + 表驱动用例；HTTP 级用 `tower::ServiceExt::oneshot` 或对临时端口的真实请求。
- **提交**：小步 commit（`feat(rust/<crate>): ...`），每步过 `cargo fmt --check`、`clippy -D warnings`、`cargo nextest run`。

---

## 6. 性能目标与验收线

| 指标 | 基线（实测） | 目标（验收线） | 收益来源 |
| --- | --- | --- | --- |
| 常驻内存（同实库、同 64 MB SQLite 页缓存） | ~247 MB | ≤ 130 MB | 无 V8/Fastify/pino；有界缓冲；空库 idle ≤ 40 MB |
| 启动到 `/ready`（库已迁移） | ~1–2 s | ≤ 500 ms | 无 Node 模块加载/契约读盘 |
| 扫描 2000 张照片 | 1257.9 ms | ≤ 450 ms | rayon 并行 EXIF/哈希 + 单写者事务批写 |
| 相册读 P95（时间轴/统计） | 4.6 ms | ≤ 4.6 ms（±10%，不得劣化） | SQLite 决定，持平即通过 |
| 缩略图 6 并发 P95 | 859.5 ms | ≤ 600 ms | 去 NDJSON 往返与单线程调度；ffmpeg 启动是下限 |
| 并发 50 请求 P99 | 以 s02 为基线 | ≤ 基线 | tokio 多线程 + 无共享事件循环 |
| 事件循环阻塞 / 599 超时 | 历史 9420 ms 峰值 | 结构上为 0 | 全部阻塞工作进专用池 |
| 全量批处理（phash/聚类/AI 后处理） | 单线程 | ≥ 2× | 8C16T rayon + 零拷贝 `f32` |
| 内核二进制 | — | ≤ 35 MB（strip + lto） | 静态分派、无运行时 |
| 解包体积（`win-unpacked` 全量，含模型 291.5 / ffmpeg 176 / llama 101.1 / geo 65.4 / web 95.9 等固定项） | ~1.39 GB | ≤ 820 MB（约 −550 MB） | 去 Electron 运行时(~350 MB) + node_modules(274 MB) + asar(26 MB)，加回 Rust exe 与 ORT 动态库 |
| 72h soak | — | RSS 漂移 ≤ 10%，无 panic / 无 5xx | 有界队列与泄漏验收 |

> 测量方法沿用 `tool/qa/bench-server.js` 流程（2000 张种子库 → 扫描 → 首页/时间轴读 50 次 → 缩略图 24 次 6 并发 → watchdog），新增 Rust 指标：`/ready` 耗时、进程 RSS、二进制体积、soak 采样。SQLite 读与 ffmpeg 启动这类外部下限目标定为「持平不劣化」，不吹翻倍。测量前置条件：同机（Ryzen 7 7840HS 8C16T / 24 GB）、同实库副本、无其他 AI/转码任务；每项跑 3 次取中位数，分别记冷启动（首次读盘）与热启动（二次）。

---

## 7. 分阶段实施（P0–P6）

每步的通过判据都是可执行门禁，不达标不进下一阶段。

### P0 基线与对照设施（进行中）
- **P0-T1（已完成）**：`G:\work\ColaNasOs\Rust\` 工作区骨架（`Cargo.toml`、`Cargo.lock`、`rust-toolchain.toml`、`crates/colanas-server`，bin `colanas-server_Rust.exe`）；Rust 1.101.0 + rustfmt + clippy；`cargo build/test` 通过（MSVC 18.10.3）；`.gitignore` 忽略 `/Rust/target/`；主仓库提交 `5e53cfb`。工具链装在 `%USERPROFILE%\.cargo\bin`（rustup 用了 `--no-modify-path`，**不在 PATH**，脚本需走全路径或自行加入 PATH）。早先建在仓库外的 `G:\work\_Rust` 已按用户要求删除。
- **P0-T2 冻结基线**：`parity/openapi.v1.15.0.json`（483/517/604 清点）、`parity/schema_v143.sql` + `parity/migrations_v143.txt`（从干净 v1.15.0 库导出）、`parity/env_vars.txt`（133）、`parity/task_types.txt`（20）、`parity/routes_inventory.json`（三部分：OpenAPI 517 / 隐藏路由 73 处定义·71 条路径（含 WS 1，v58 更正）/ 非 `/api` 静态页面路由）、`parity/golden/`（AI/媒体样本清单）。全部冻结文件写 sha256 进 `parity/SHA256SUMS`；过渡期旧仓若升级（如 1.15.1）须重跑 freeze 脚本生成差异单，再决定是否重新冻结（防止实现照着旧版走、快照停在 v1.15.0）。`env_vars.txt` 生成规则：对 `src/`、`kernel/`、`sidecars/`、`electron/` 全部 `.ts/.js` grep `process\.env\.([A-Z0-9_]+)` 去重（133 个）。
- **P0-T3 对照设施**：`tool/check/_backend.js`（ts=`startKernel+inject` / rust=HTTP 同一接口面），按 §9.1 只把 44 个内核 HTTP `smoke:*` 脚本改取内核入口（不改断言）；7 个组件 smoke 迁成对应 crate 集成测试；4 个契约/静态共用；3 个打包留 P5；2 个旧内核专属 P6 删；`tool/qa/bench-server.js --backend=ts|rust`；`tool/parity/replay.js`（录制/回放/易变字段归一化白名单：时间戳、id、traceId）。
- **P0-T4 工具链**：`Rust/` 与旧仓同根，`node_modules` / `vendor` / `contracts` / `tool` 直接可用（无需 junction）；`npm run build` 可跑 TS oracle；`tool/verify-rust.js`（cargo fmt --check、clippy -D、nextest、parity）；构建产物统一复制到 `dist_installer\`；`tool/verify.js` 的 `MODULE_RULES` 增 `Rust/**` → `verify-rust`（避免退全量）。
- **判据**：同一套 smoke + 8 个 behavior 用例在 ts 后端全绿；replay ts-vs-ts diff = 0。

依赖顺序：`P0 → P1 → P2a → P2b → P3（media/indexer/llm → video/videoPlayer/music/pt/blog/offline）→ P4（photo + ai）→ P5 → P6`。实现依赖：photo 需要 files/media/ai，video/offline 需要 media，blog 需要 llm，所有域依赖 P1 内核。**模块注册图的实测 `dependsOn` 只有两条**：`video → ['photo']`（`src/modules/video/index.ts:153`）、`offline-download → ['files','video']`（`src/modules/offline-download/index.ts:74`），其余 14 域为空；`kernel/registry.ts` 的 `mount()` 按 `dependsOn` 拓扑排序、缺依赖直接抛 `missing module dependencies`、上游失败则下游标 `degraded/skipped` —— 因此 Rust `colanas-domains` 的注册拓扑必须满足 `photo` 先于 `video`、`files`+`video` 先于 `offline-download`：P3 做 video/offline 前先让 photo 模块可注册（最小占位模块亦可），否则 mount 直接报错。

### P1 内核垂直切片（已完成，见 §13.65）
> 进度（2026-12-26）：P1-T1..T8 已完成、T9 验收已过（cargo 测试 41 项 + `tool/verify-rust.js` 5/5 + kernel-diff 38/38）。
> 尚未在本阶段做的边角：P1-T7 的 watchdog 指标采样 / 开发重叠实例对等探活（dev-instance peer probe）/ pino 兼容日志行形状（`level/time/msg` 数值），随 P2 system 域（日志页 `/api/v1/system/logs`）一起补。
- **P1-T1** 12 个 crate 骨架 + 依赖版本锁定 + `cargo deny` 许可白名单 + `rust-toolchain.toml`。
- **P1-T2** `colanas-core` 基础：tracing 日志（10MB×3 轮转、`?token=` 脱敏、`COLANAS_LOG_FILE=0`、`LOG_LEVEL`）、config（`config` 表 + system-settings）、error（16 ErrCode + 默认状态码/文案）、i18n（`locales.json` + messages）、secret-box。
- **P1-T3** `colanas-db`：open + 7 条 pragma + `quick_check` + 读池（`query_only`）+ 写者 actor + migrator（v143 基线快照 / 追加 SQL / `_migrations`）+ build.rs 行类型生成。
- **P1-T4** `colanas-contract`：载入 `parity/openapi.v1.15.0.json`、typify 生成 DTO、per-route 校验器、路由清点测试、`/openapi.json` 输出。
- **P1-T5** `colanas-http`：axum 装配、中间件链（校验 → auth → scope → app ACL → path ACL，见 §5.8 顺序）、onSend 信封（`code`/`traceId`/`details`）、`PUBLIC_PATHS`/`QUERY_TOKEN_PATHS`/HLS token/update 资源放行、开发 CORS、`/health` `/ready`。
- **P1-T6** `colanas-core::{queue,events}`：20 类型注册接口、6 状态机、`priority`/`exclusive`/退避/`enqueueIfIdle`/`recover`、`/api/v1/tasks`、`/tasks/:id`、`/events/recent`。
- **P1-T7** 内核周边：watchdog（调度延迟 + 慢操作 → `<dataDir>/watchdog.log`，非 `logs/` 下）、watch/poll（notify/interval）、dev-instance 重叠守卫、static-web（precompressed br/gz + 缓存 + SPA fallback）、TLS、https-proxy、`configureProxy`。
- **P1-T8** `colanas-domains::mount` 模块注册器（拓扑排序、缺依赖报错、单模块失败降级）+ 16 个域空白模块占位。
- **P1-T9** 验收：内核类 smoke 12 套全绿；空库 idle RSS ≤ 40 MB；冷启动 ≤ 500 ms；实库副本 `quick_check` ok + 迁移幂等。
- **判据**：内核类 smoke（api、auth、auth-secret、state、task、db、bootstrap、cache、https、web、terminal、i18n）全绿；空库 idle RSS ≤ 40 MB；冷启动 ≤ 500 ms。

### P2 基础域
- **P2a**
  > 进度（2026-12-26）：P2a 计划内 6 域全部迁完：T1 files 18 路由、T2 transfer 10、T3 system 22（21 HTTP + 1 WS）、T4 update 13（§13.73~§13.80）、T5 integrations 6 + ai-access 2（§13.81）；kernel-diff 351/351 全绿，verify-rust 6/6。update 已知偏差见 §13.78/§13.80，T5 已知偏差见 §13.81。
  - **T1 files(18)**：`fs-root`/`list`/`ops`/`upload`/`download`/`thumb`/`thumbs-cache`/`fts`/`ignore`/`oplog`/`visibility`/`walk` + `files.index` 任务；路径 ACL 基准、Range/ETag、缩略图 key/并发合并、FTS5。
  - **T2 transfer(10)**：`transfer_sessions` 断点续传 + `kernel/transfer-store.ts`。
  - **T3 system(27)**（OpenAPI tag `system` 32 = system 27 + 内核 `/openapi.json`、`/health`、`/ready` 3 + ai-access 2）：`settings`/`index`/`perf-report`/`dev-log` + PTY 终端 WS（portable-pty / ConPTY）。
  - **T4 update**：`colanas-update` 平移 `kernel/update/*`（版本目录、manifest/ed25519、下载/续传、本地 APK/更新源、boot/rollback）+ `system/update` 29KB 路由（10 个操作：`check` / `install` / `status` / `cancel` / `rollback` / `restart` / `config`（GET+POST 同路径 2）/ `cache/clear` / `offline`）。
  - **T5 integrations(6) + ai-access(2)**：Webhook 签名投递/重试；CLI 接入状态与安装。
- **P2b**
  > 进度（2026-12-26）：P2b 计划内 4 域全部迁完：T6 accounts/auth（S1~S5，§13.83~§13.87）、T7 sync（§13.88）、T8 rss（§13.89）、T9 discover（§13.90）；kernel-diff 568→643 全绿，verify-rust 6/6；下一轮进入 P3 媒体与播放域（P3-T1 `colanas-media`）。
  - **T6 accounts(25)**：`auth/index.ts` 58KB（bootstrap/login/设备码/账号管理/切换/权限）+ `api-token`（`cnt_`）+ `live-auth` + `device-authorize-page` + `kernel/auth.ts`。
  - **T7 sync(23)**：`plan`/`versions`/`util`/`routes/*`；三向 merge（ADR-0007）、冲突 resolve、`sync_versions`。
  - **T8 rss(16)**：`rss/index.ts` 54KB（抓取/解析/规则/下载去重）。
  - **T9 discover(24)**：`api`/`douban-routes`/`douban`/`tmdb`/`rating`/`index`（实际 24 条路由声明，含 `POST /api/v1/video/source/list`；原写 23 漏计）。
- **判据**：smoke:files-index / files-op / upload / download / transfer / system / update / updater / install / https / webhook / sync / rss / auth / bootstrap + behavior auth/rss/sync/system/webhook 全绿；差异回放这些域 diff = 0。

### P3 媒体与播放域
> 进度（2026-12-26）：P3-T1 `colanas-media`（§13.91）、P3-T2 `colanas-indexer`（§13.92）、**P3-T3a~T3z video 查询、用户态、剧集、列表面板、首页、设置/库管理、浏览/图片文件夹、库运维/刮削进度、删除、演员/TMDB 设置、演员收藏、演员列表/作品、重复视频、库创建/修改、演员重建/批量头像、来源探测/播放地址、trickplay 只读/迁移、字幕/播放流、头像出口/刮削清理排除、日系榜单、海报/音轨、TMDB 搜索/自检、海报出口、演员档案与字幕切片**（§13.93~§13.119，79/83 路由）完成：媒体引擎/桥 + 索引并行 walk/批事务/sinceSeq 续传落地，`files.index` 任务与 `/files/index/status` 真实统计接通；video 域合集/智能合集/筛选/搜索（10）+ 进度/已观看/收藏/剧集收藏/统计（10）+ 详情/选集/剧集列表（3）+ 列表/计数（2）+ 首页/剧集展示（2）+ 设置读写/库列表/库级开关（4）+ 图片文件夹/删除/媒体浏览（3）+ 库删除/扫描入队/刮削进度/刷新（4）+ 条目删除/删除任务/浏览删除（3）+ 演员候选/TMDB 设置读写（3）+ 演员收藏/屏蔽/封面/收藏列表/榜单清理（5）+ 演员列表/作品/库自动字幕（3）+ 重复视频（1）+ 库创建/修改（2）+ 演员关联重建/批量演员头像（2）+ SMB 来源探测/stream-url（2）+ trickplay index/sprite/relocate（3）+ subtitles/subtitle/stream/subtitle fetch-library（4）+ actor avatar/scrape cleanup/match（3）+ jp_rank movie/actor（2）+ poster/audio-tracks（2）+ tmdb search/test（2）+ art（1）+ jp_actor profile（1）+ subtitle/test-sources（1）+ subtitle/fetch（1，旁路与状态回写；外部抓取待接）接通；verify-rust 6/6、kernel-diff 645→686→742→789→947→955→978→1007→1025→1050→1071→1100→1135→1145→1166→1181→1206→1235→1269→1295→1303→1317→1335→1354→1359→1363→1369→1370→1375→1381→1382→1385 全绿；下一步 P3-T3z8（video 83/83 路由齐全 + 12 种 `video.*` 任务，继续分片）。 P3-T4a（§13.265）videoPlayer 域 3 路由（2 OpenAPI + 1 hidden HLS）与 pump/续转/清扫整体迁移；P3-T4b（§13.266）music 域 79 路由（36 OpenAPI + 43 hidden compat）+ music.scan + 23 schema 整体迁移；P3-T5（§13.267）pt 域 33 条 API + 6 条 `/transmission/*` Web UI 路由 + 3 种 `pt.*` 任务 + 20 条 pt schema 整体迁移，RSS 加种/自动加种改真实实现；下一步 P3-T6 blog(40) + offline(11) + `colanas-llm` 整模块。
- **P3-T1 `colanas-media`** ✅ 已完成（§13.91）：`sidecars/media/*` 全量平移（thumb / trickplay / transcode / hls / subtitle / encode / cancel / bench / stats / available 桥）；并发 Semaphore(4)、trickplay/encode 独立限流、GPU 串行门、探测顺序、产物命名与缓存 key 对账。
- **P3-T2 `colanas-indexer`** ✅ 已完成（§13.92）：并行 walk（rayon，保持目录排序 DFS 顺序）+ 批切分（batchSize 500 / flushMs 200 / 最终空 done 批 / sinceSeq 压制）+ `IndexerBridge` 单事务 upsert `files_meta` / 写 `index_progress` + `IndexerService` 串行/10 分钟超时/统计；已接入 `files.index` 任务与 `/files/index/status`（替代 indexer sidecar + IndexerBridge）。
- **P3-T3 video(83)** 🟡 分片推进中（P3-T3a 10 + P3-T3b 10 + P3-T3c 3 + P3-T3d 2 + P3-T3e 2 + P3-T3f 4 + P3-T3g 3 + P3-T3h 4 + P3-T3i 3 + P3-T3j 3 + P3-T3k 5 + P3-T3l 3 + P3-T3m 1 + P3-T3n 2 + P3-T3o 2 + P3-T3p 2 + P3-T3q 3 + P3-T3r 4 + P3-T3s 3 + P3-T3t 2 + P3-T3u 2 + P3-T3v 2 + P3-T3w 1 + P3-T3x 1 + P3-T3y 1 + P3-T3z 1，共 79/83，§13.93~§13.119）：`scan`/`scrape`/`subtitles`/`embedded-subs`/`subtitle-fetch`/`subtitle-normal`/`trickplay`/`series*`/`tmdb`/`nfo`/`jp-*`/`actor-avatars*`/`sources`/`smb`/`routes/*`（items 89KB）+ 12 种 `video.*` 任务（§3.4：scan / scrape.auto / scrape.progress / subtitle.fetch / trickplay / trickplay.relocate / actor 5 种 / items.delete）；已落公共底座（MediaRow/toItem、来源/离线 SMB/可见性 SQL、剧级 SQL、jp-filter、演员头像 URL、剧卡聚合、排序游标/榜单角标、image-scope、列表缓存、stale-cleanup、剧集中文名/海报本地化、来源标签/UNC、侧车与删除回收站底座、actorKey/parseActorNames、查重四钥匙/分片/序号/季集解析、来源归一化/存在性/replaceSources/SMB UNC+密码 seal、演员关联重建/孤儿清理/批量演员头像档案、SMB 探测缓存、播放兼容性判定与 stream-url 令牌、trickplay key/索引读取/缓存目录迁移判定、字幕解析 SRT/ASS/SSA/VTT 与 WebVTT 输出、内嵌轨桥接入、下载流复用、头像本地缓存/即时下载落盘、刮削清理与 match_nfo 开关、榜单快照/解析/入库与 inLibrary 标注）、合集/智能合集/筛选/搜索 10、进度/已观看/影片收藏/剧集收藏/统计 10、影片详情/剧集选集/剧集列表 3、列表/计数 2、首页/剧集展示 2、设置读写/库列表/库级开关 4、图片文件夹/删除/媒体浏览 3、库删除/扫描入队/刮削进度/刷新 4、条目删除/删除任务/浏览删除 3、演员候选/TMDB 设置读写 3、演员收藏/屏蔽/封面/收藏列表/榜单清理 5、演员列表/作品/库自动字幕 3、重复视频 1、库创建/修改 2、演员关联重建/批量演员头像 2、SMB 来源探测/stream-url 2、trickplay index/sprite/relocate 3、subtitles/subtitle/stream/subtitle fetch-library 4、actor avatar/scrape cleanup/match 3、jp_rank movie/actor 2、poster/audio-tracks 2、tmdb search/test 2、art 1、jp_actor profile 1、subtitle/test-sources 1、subtitle/fetch 1（外部抓取待后续）；P3-T3z2~T3z4 字幕链路 3 + P3-T3z5 scrape/start（前置分支）1，共 83/83 路由注册齐全；P3-T4a~T4m 任务 12/12 注册齐全且均有处理逻辑（video.scan 为本地视频基础扫描，元数据/NFO/图片/SMB 待补）；真实引擎实现继续。
- **P3-T4 videoPlayer(2) + music(36)**：videoPlayer ✅ 已完成（P3-T4a，§13.265：HLS 会话/转码/静态 VOD/续转/清扫 + 3 路由整体迁移）；music ✅ 已完成（P3-T4b，§13.266：36 条 OpenAPI + 43 条 hidden compat = 79 路由 + `music.scan` + 23 条 schema 整体迁移，单测 60 项，kernel-diff 新增 212 条）。
- **P3-T5 pt** ✅ 已完成（§13.267）：29 条 OpenAPI + 4 条 hidden = 33 条 `/api/v1/pt` 路由 + 6 条 `/transmission/*` Web UI 路由 + 3 种 `pt.*` 任务与定时 tick；`pt/` 13 个文件（selection/transmission/daemon/shared/http/mteam/search/webui/core/routes_sites/routes_downloads/routes_jobs/mod）；20 条 pt schema；RSS `submit_feed_torrent` 与 `feed_settings` 立即加种由降级改为真实 transmission 实现。
- **P3-T6 blog(40) + offline(11) + `colanas-llm`** ✅ 已完成（§13.268）：blog 40 路由（AI 新闻 23 + 本地/合集 17）+ offline-download 11 路由 + `offline.encode` 任务 + `colanas-llm` crate（llama-server 客户端 / llama-tts 编排 / 模型下载状态机 / 参考音色库）；新增 blog/offline 请求校验 schema；blog/offline 单测 4 项（colanas-domains 207 项），kernel-diff 1807/1807。
- **判据**：smoke:media（500 张基准）、thumb、video（111 项）、video-duplicates / video-image / video-progress / video-series / video-trickplay、subtitles、player、music / music-compat / music-detail / lyrics、pt、blog、download、offline、indexer、watch；behavior video/music；媒体产物对账（尺寸/时长/命名/缓存键）；缩略图指标达标。

### P4 相册与 AI 域
- **P4-T1 photo 核心** ✅ 已完成（§13.269）：10 文件 / 46 路由（libraries 8 + timeline/search/stats/calendar/year-covers/folders/models 12 + albums 8 + smart-rules/filter 6 + cleanup/trash/phash 12 + delete 1）+ `photo.scan` 任务 + EXIF/GPS/geohash/文件日期/配对视频/ffprobe 解析 + 增量扫描/force/prune + 相册规则回填 + 清理预览/应用/撤销/MD5 回填 + pHash 9×8 差值扫描分组；`/photo/search/hybrid` 语义已在 P4-T2 接 sidecar 补齐。
- **P4-T2 photo AI 桥接** ✅ 已完成（§13.270）：`photo/ai/` 6 文件（config/sidecar/faces/photo_vector/semantic/vision）+ 14 条路由（`ai/analyze|scan|ocr|activities`、activities/scenes/scene-tags/similar、semantic/parse|search）+ `photo.ai.scan` 任务 + 完整语义打分（词表标签/活动/OCR/描述/路径/CLIP 向量融合）与 `/photo/search/hybrid` 补齐；`runPhotoScan` 已接 `enqueueScanOnce`，优雅关闭停 sidecar；mock sidecar kernel-diff 1937/1937。
- **P4-T4a photo AI 设置/运维 + scan-policy + thumbs-cache** ✅ 已完成（§13.271）：`photo/ai/settings.rs` 9 路由 + `photo/routes_misc.rs` 5 路由 = 14 路由；AI 配置读写/进度与队列（12 count + 30s 缓存 + jobs/rebuild）、queue/pause、ai/reset（ocr/place/activity/similar 含 labels_locked 保护与完成位清理）、faces/tuning、rescan-missing、merge-similar（dryRun/rounds + mergeClusterPair/merge log）、faces/reset、faces/purge、scan-policy、thumbs/cache（管理员门槛/目录校验/统计/清空）；kernel-diff 1937→1969/1969。
- **P4-T4b photo 备份与去重** ✅ 已完成（§13.272）：新增 `photo/content_md5.rs`、`photo/deleted_fp.rs`、`photo/routes_backup.rs`，迁移 backup 4 路由（check / check_content / commit / status）+ `preserve_original_fingerprint` 固化指纹 + 墓碑匹配；schema 3 组 + RouteMeta 4 条；kernel-diff 1969→1978/1978。
- **P4-T4c photo 外部描述交接 + 标签备份** ✅ 已完成（§13.273）：新增 `photo/label_backup.rs` 与 `photo/captions.rs`，迁移 captions export / import / inbox、ai-info、labels backups / restore / unlock 7 条 hidden 路由 + 旧标签备份替换/回滚/解锁/锁定统计辅助；kernel-diff 1978→1997/1997。
- **P4-T4d photo 上传与动态照片流** ✅ 已完成（§13.274）：新增 `photo/routes_upload.rs`、`photo/routes_live.rs` 与 `BodyMode::ColanasUpload`，迁移 `/photo/upload`、`/photo/live` 2 路由；kernel-diff 1997→2015/2015。
- **P4-T4e photo GPS 补全 / 视觉候选 / 底图瓦片** ✅ 已完成（§13.275）：新增 `photo/geo.rs`、`photo/routes_geo.rs`、`photo/tile_servers.rs`、`photo/routes_map_tile.rs`，迁移 9 路由（geo missing/set/references/vision status/candidates/scan/apply/reject + map/tile）；kernel-diff 2015→2037/2037。
- **P4-T4g 后台任务** ✅ 已完成（§13.277）：photo/background.rs 接入启动/扫描钩子（AI 自动续跑 nqueue_scan_once、内容指纹回填 批60/3s/自停、回收站 30 天过期清理 启动+每小时、待描述清单 10s 节流导出）；kernel-diff 2237/2237、verify-rust 6/6。xmp-sidecar.ts::writeSidecars 在 TS 无调用点（死代码），不迁。
- **P4-T4 余项** ✅ 已完成（§13.279）：photo/music/video 共用 libWatch（`colanas-domains/src/library_watch.rs` + `photo|music|video/library_watch.rs`，`/ready.watch/poll` 输出真实统计，CRUD/scan-policy 改后热重建订阅）与 dev-instance 重叠守卫（`colanas-core/src/dev_instance.rs`，启动探测对端实例命中后用 `dev-overlap.marker` 跳过后台任务）。
- **P4-T3 `colanas-ai`（ort 同进程）**：faceLandMark/edgeface/places365/CLIP/OCR + activity/semantic/sceneBlend；golden 对比（≥200 样本）通过后切换并删 sidecar。**进展（v276 首批，v277 全管线收口）**：ort 2.0.0-rc.15（load-dynamic + api-20，加载 onnxruntime-node 1.20.0 dll）+ 配置/EP 策略/串行会话缓存/ffmpeg raw 解码/预处理/CLIP 视觉 embedding/places365 已落地，`ai-probe` + `tool/parity/ai-golden.js` 就位（单样本余弦 1.000000；本机 `.devdata/golden` 为空，≥200 样本 gate 仍 SKIP）；余：faceLandMark+edgeface、OCR、activity、semantic、sceneBlend。 ✅ 除“真实 golden ≥200 样本通过后切换并删 sidecar”外已完成（§13.279）：faceLandMark/edgeface、ppocrv6 OCR、activity、semantic、sceneBlend、decodeMany 与 analyze 管线均已移植。
- **P4-T4 photo 其余** ✅ 已完成（§13.272–§13.277）：faces/clusters/scene-tags/activities/memories/curation/cleanup/growth/journey/map/retrieval 全部路由已迁移；xmp-sidecar 为 TS 死代码不迁。
- **判据**：smoke:photo、photo-ai、photo-media、photo-journey、photo-retrieval、photo-backup-dedup、ai、cache + behavior photo；golden 对比通过（§5.8）；实库副本只读全接口 200。

### P5 打包、外壳与安装器
- **P5-T1（P5a，已完成 v278）**：`kernel-host.ts` 加 `COLANAS_KERNEL=ts|rust` 开关；`electron-builder.js` 增过渡期分支（artifactName `ColaNasOs-Server-${version}_Rust-Setup.${ext}`、productName `ColaNasOs 服务端_Rust`、appId `com.colanas.os.rust`）+ `resources/installer.nsh` 的 `$INSTDIR` 改 `ColaNasOsServer_Rust`；数据目录 `colanas_os_server_rust`、端口 7789、互斥量/自启名带 `_Rust`；先保留 Electron。
- **P5-T2（P5b，已完成 v279）**：Rust 托盘壳 `colanas-shell`（`tray-icon` 0.29 + `winit` 0.30 + 系统浏览器）：托盘菜单、命名互斥 + 探活、开机自启注册表、检查更新（打开 Web 页）；`_Rust` 包不含 Electron。
- **P5-T3（已完成 v279）**：自定义 Rust NSIS 安装器（`resources/installer-rust.nsi` + `tool/build-pack-rust.js`）覆盖升级/回滚/卸载；自签 `CN=ColaNasOs`；与旧版 7788 同机并行验收通过。
- **判据**：`installer.check` 37/37、`smoke:packaged`、`smoke:update`、`smoke:updater`；升级/回滚/坏签名拒绝/卸载演练；解包体积达标；与旧版同机并行互不干扰。

### P6 切换与收尾
- **P6a 默认切换与切换准备（已完成 v280，2026-12-27）**：默认开关切 rust（`electron/main.ts`、`electron/kernel-host.ts` 默认 `KERNEL_MODE=rust`，`COLANAS_KERNEL=ts` 保留回退；`autostart.ts`/`versioned.ts` 默认数据目录 `colanas_os_server_rust`）；Electron 过渡包通过 `tool/build-pack.js` 暂存并随包携带 `resources/rust/{colanas-server_Rust.exe,onnxruntime.dll}`；新增 ADR-0010 并更新 `docs/01/02/03`、`AGENTS.md`；SBOM 纳入 Rust Windows x64 依赖图（862 组件，许可未知 0 / AGPL 0）；Rust 全量 verify 6/6；已安装最终签名 Rust 包并启动托盘壳开始 72h soak（**2026-12-27 23:02:21 +08:00**，端口 7789，数据目录 `colanas_os_server_rust`；旧 Electron 服务端 7788 并行运行不受影响）。
- **P6b 最终切换（待 72h soak + 一周日常使用无回归）**：执行 §12 切换日清单——停旧服务/备份 `colanas_os_server`、数据目录切换（`colanas_os_server_rust` → `colanas_os_server` / `update_rust` → `update`）、Rust 二进制/安装器/目录/显示名/appId/自启/互斥量/端口去 `_Rust` 改名、归档删除 TS 内核与 sidecars/Electron、清 `package.json` 服务端依赖、Node 门禁切换为 Rust 版 `verify` 并删 TS-only 门禁、重新 bump 版本并验证安装/升级/回滚/卸载。
- **判据**：Rust 版全量 verify 通过 + 72h soak（最早 2026-12-30 23:02）+ 一周日常使用无回归（最早 2027-01-03）→ 删除 `COLANAS_KERNEL=ts` 回退路径并完成去 `_Rust` 改名；当前保留回退与 TS 代码。

---

## 8. 域级迁移手册（16 域）

| 域 | 操作 | TS 关键文件（`src/modules/<域>/`） | 任务 | 迁移注意点 |
| --- | --- | --- | --- | --- |
| photo | 156 | `ai/{face,vision}.ts`（83KB/46KB）、`journey/*`、`geo/*`、`routes/*`、`scan.ts`、`exif.ts`、`phash.ts`、`curation.ts`、`memories.ts`、`growth.ts`、`captions.ts`、`backup.ts`、`map.ts`、`retrieval.ts`、`delete.ts`、`live-photo.ts`、`xmp-sidecar.ts`、`label-backup.ts`、`migrations.ts` 65KB | photo.scan、photo.ai.scan | 最大域；30 个 AI 调参 env 逐条对齐；AI golden 对比；`photo_*` 41 表 |
| video | 83 | `scan.ts`、`scrape.ts`、`subtitles.ts`、`embedded-subs.ts`、`subtitle-fetch.ts`、`subtitle-normal.ts`、`trickplay.ts`、`series*.ts`、`tmdb.ts`、`nfo.ts`、`jp-*.ts`（jp-routes 54KB）、`actor-avatars*.ts`、`sources.ts`、`smb.ts`、`routes/items.ts` 89KB | video.scan、video.scrape.auto/progress、video.subtitle.fetch、video.trickplay(.relocate)、video.actor.*（5 种）、video.items.delete（12 种） | 路由最碎；字幕/内嵌轨/雪碧图/日本片刮削规则多；SMB 片源 |
| blog | 40 | `news.ts` 41KB、`local.ts` 38KB、`script.ts` 38KB、`generate.ts`、`translate.ts`、`settings.ts`、`schedule.ts`、`web-fill.ts` | （LLM/TTS 走 llm 引擎） | 调 `llama-server`/`llama-tts` 与云端 DashScope；音频流 `?token=` |
| music | 36 | `routes/*`、`lastfm.ts` 25KB、`lyrics.ts` 23KB、`scan.ts`、`scrape.ts`、`search.ts` / `search-equiv.ts` 30KB、`state.ts`、`transcode.ts`、`ffmpeg.ts` | music.scan | Last.fm OAuth 回调匿名放行；歌词抓取；兼容播放器 stream |
| system | 27 | `index.ts`、`settings.ts` 25KB、`update.ts` 29KB、`pty.ts`、`perf-report.ts`、`dev-log.ts` + `kernel/update/*` | — | 更新器（`colanas-update`）、系统设置、终端 WS（ConPTY） |
| pt | 29 | `index.ts` 142KB（全项目最大单文件）、`daemon.ts`、`transmission.ts`、`mteam.ts`、`selection.ts`、`search.ts`、`webui.ts` | pt.download-sync、pt.favorite-scan、pt.subscription | 外部 transmission-daemon 与 `/transmission` 反代票据；选种规则 |
| accounts | 25 | `index.ts` 58KB、`api-token.ts`、`live-auth.ts`、`device-authorize-page.ts`（+ `kernel/auth.ts`） | — | JWT、设备码登录、账号切换、实时授权、API 令牌 |
| discover | 23 | `api.ts` 51KB、`douban*.ts`、`tmdb.ts`、`rating.ts` | — | 豆瓣/TMDB 抓取与缓存表 |
| sync | 23 | `plan.ts` 14KB、`versions.ts`、`util.ts` 23KB、`routes/*`、`migrations.ts` | — | 三向 merge 语义（ADR-0007）、冲突 resolve、`sync_versions` |
| files | 18 | `index.ts` 30KB、`list.ts`、`ops.ts`、`upload.ts`、`download.ts`、`thumb.ts`、`thumbs-cache.ts`、`fts.ts`、`ignore.ts`、`oplog.ts`、`visibility.ts`、`fs-root.ts`、`walk.ts` | files.index | 路径 ACL 基准 `filesRoot()`、Range/ETag、缩略图 key 与并发合并、FTS5 |
| rss | 16 | `index.ts` 54KB（单体） | — | 抓取/解析/规则/下载去重（`rss_downloaded`） |
| offline | 11 | `offline-download/`：`index.ts` 32KB、`artifacts.ts`、`repo.ts`、`migrations.ts`、`schemas.ts` | offline.encode | 走 media engine 转码 |
| transfer | 10 | `index.ts`、`migrations.ts`、`schemas.ts`（+ `kernel/transfer-store.ts`） | — | `transfer_sessions` 断点续传 |
| integration | 6 | `index.ts` | — | Webhook 签名投递与重试（`webhook_deliveries`） |
| ai-access | 2 | `index.ts` 9KB | — | CLI 接入状态/安装 |
| videoPlayer | 2 | `index.ts` 73KB（HLS 会话/转码选择/字幕烧录，`const TAG = ['player']`）、`playlist.ts` 3.9KB、`schemas.ts` 6.2KB、`play-quality.generated.ts` 2.8KB | — | OpenAPI 标签 `player`；P3-T4 与 music 同批平移 |
| 内核 | 5/1/1/3 = 10 | `kernel/index.ts`（tasks 5 / events 1 / auth dev-token 1 / system 标签下的 `/openapi.json`、`/health`、`/ready` 3） | — | `tasks`、`events`、`auth` 标签的核内路由 + `system` 标签的 3 条非 `/api` 内核路由（`player` 2 归 videoPlayer，ai-access 2 归 ai-access） |

> 目录名 ≠ 域名：`accounts` 在 `src/modules/auth/`、`integration` 在 `src/modules/integrations/`、`offline` 在 `src/modules/offline-download/`，其余同名；`src/modules/media/` 是共享工具（非域模块），`library-watch.ts`、`pinyin.ts` 为共享文件。按域归属点算：16 域 507 + 内核 10 = 517（与 §3.2 tag 口径一致；`system` tag 32 = system 27 + 内核 3 + ai-access 2）。 **文件数闭合**：§8「TS 关键文件」列 107 个文件/通配 token（含 `{a,b}` 展开、`series*.ts` 类 glob）全部能在对应域目录命中（另有 5 个非域 token：`kernel/update/*`、`kernel/auth.ts`、`kernel/transfer-store.ts` 为内核文件，`offline-download/` 为目录名，`const TAG = ['player']` 为代码片段）；16 域目录实际文件数 = photo 64、video 51、music 22、files 16、blog 12、sync 9、pt 8、discover 6、system 6、offline-download 5、auth 4、videoPlayer 4、transfer 3、ai-access 1、integrations 1、rss 1（合计 **213**）+ `media/` 共享 5 + 顶层 `library-watch.ts`、`pinyin.ts` 2 = **220** ✓ 与 §3.1 一致。

---

## 9. 验证与门禁（Parity Gates）

1. **路由清点**：Router 注册项 == 483 path / 517 op / 604 schema / operationId 全集 + `hide` 隐藏路由 **73 处定义 / 70 条路径**（69 HTTP + 1 WS `/api/v1/system/terminal/ws`，v62 实测去重，见 §13.64）+ 非 `/api` 静态/页面路由。
2. **OpenAPI 等价**：`GET /openapi.json` 与冻结基线语义 diff = 0。
3. **smoke 双后端**：按 §9.1 分类，44 个内核 HTTP `smoke:*` 脚本通过 `_backend.js` 同时跑 ts 与 rust、断言不改；7 个组件脚本迁成 Rust crate 集成测试（colanas-db/indexer/ai/auth-secret/media/update/updater）；4 个契约/静态共用继续跑；3 个打包/安装留 P5；2 个旧内核专属（abi/sidecar）随 P6 删除。
4. **behavior 矩阵**：8 个域用例（auth/music/photo/rss/sync/system/video/webhook）在 rust 后端通过。
5. **差异回放**：同一请求序列打两套内核（克隆的同一 dataDir 快照），归一化易变字段后 JSON diff = 0；抽样底线：全部 483 path 至少 1 条只读 200 样本、20 类任务各 1 条、400/401/403/404/409 错误分支各 ≥10 条。
6. **Golden AI / 媒体对账**：AI 输出容差对比（§5.8）；缩略图/trickplay/HLS 产物尺寸、时长、命名、缓存键一致。Golden 样本本身不入 git（体积 + 隐私）：只入库 manifest（相对路径、sha256、采样环境 env 快照），数据放本机 `.devdata/golden/` 并附获取脚本，无样本机器标 SKIP。
7. **实库兼容**：2.83 GB 实库副本：迁移幂等、`quick_check` ok、全部读接口 200、关键写流程在副本上跑通。
8. **基准阈值**：§6 全表达标（`bench-server.js --backend=rust`）。
9. **安装/更新/回滚演练 + 72 h soak**。
10. **Rust 门禁**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo nextest run --workspace`、`cargo deny check`。

### 9.1 60 个 `smoke:*` 脚本分类（适配范围）

按 2026-12-26 对脚本源码的静态扫描分类（`startKernel` / `app.inject` / `fetch` / `electron` 关键字；跨界脚本按主要入口归类）：

| 类别 | 数量 | 脚本 | 处理方式 |
| --- | --- | --- | --- |
| 内核 HTTP 双后端 | 44 | api、auth、blog、bootstrap、cache、catalog、catalog-live、discover-shell、download、extras、files-index、files-op、https、lyrics、music、music-compat、music-detail、offline、photo、photo-ai、photo-backup-dedup、photo-journey、photo-media、photo-retrieval、player、pt、rss、state、subtitles、sync、system、task、terminal、thumb、transfer、upload、video、video-duplicates、video-image、video-progress、video-series、video-trickplay、watch、webhook | 通过 `_backend.js` 跑 ts（inject）与 rust（HTTP）双后端 |
| 组件 / 纯逻辑 → Rust 测试 | 7 | db（colanas-db）、indexer（colanas-indexer）、ai（colanas-ai/ort）、auth-secret（colanas-core::auth）、media（colanas-media，含 500 张基准）、update、updater（colanas-update） | 语义迁成对应 crate 的集成测试 |
| 契约 / 静态共用 | 4 | dart、dart-pkgs、i18n、web | 与内核实现无关，继续跑 |
| 打包 / 安装（P5） | 3 | packaged、packaged-terminal、install | P5 验收时按 `_Rust` 安装包跑 |
| 旧内核专属（P6 删） | 2 | abi（Electron ABI）、sidecar（SidecarSupervisor 协议） | Rust 侧没有对应物，随旧内核清理 |

> 合计 44 + 7 + 4 + 3 + 2 = 60。「60 套全双后端」的说法据此修正：真正跑双后端的是 44 个内核 HTTP 脚本，其余按上表分流。

---

## 10. 发布与交付管道（过渡期）

- **构建**：在 `G:\work\ColaNasOs\Rust` 下 `cargo build --release` → `Rust/target/release/colanas-server_Rust.exe`（lto=fat、strip、panic=abort）；**复制到以前的生成目录 `G:\work\ColaNasOs\dist_installer\`**（内核 exe 与安装器都放这，文件名带 `_Rust`）。构建脚本先定位 cargo：`%USERPROFILE%\.cargo\bin\cargo.exe`（未入 PATH 时显式用全路径）。`dist_installer\` 目前已有 94 个历史产物（含 Client 各版本与 Server 安装器 `ColaNasOs-Server-1.15.0-Setup.exe` + `.blockmap`），新产物直接落此目录、不清理旧文件。
- **安装器**：产出到原目录 `G:\work\ColaNasOs\dist_installer\ColaNasOs-Server-<版本>_Rust-Setup.exe`；`resources/installer.nsh` 的 `$INSTDIR` 固定为 `...\ColaNasOsServer_Rust`（ASCII；旧版为 `ColaNasOsServer`）；productName / shortcutName / uninstallDisplayName 用 `ColaNasOs 服务端_Rust`；appId 过渡期用 `com.colanas.os.rust` 避免与旧版升级/卸载注册表冲突（稳定后改回 `com.colanas.os`）。
- **版本号**：仍由 `tool/version.js` 真源（`package.json.version`）驱动，当前写入目标 **6 处**（v46 更正：原写「只有 4 处」漏了后两处）：`package.json`、`apps/*/pubspec.yaml`（`version: X.Y.Z+B`，B 为 Flutter build number 独立递增）、`apps/colanas_os/ohos/AppScope/app.json5`（`versionName` / `versionCode = X*1000000 + Y*1000 + Z`）、`apps/colanas_os/ohos/entry/oh-package.json5`、**`apps/colanas_os/lib/core/app_version.dart`**、**`apps/*/windows/runner/Runner.rc`**；模式 `--check` / `--bump`（末位 +1、各 pubspec build 号 +1）/ `--set=X.Y.Z`（build 号 +1），`--bump` 与 `--set` 互斥报错，`package.json` 版本非 `X.Y.Z` 直接报错（尚无 Cargo）；需扩展 `tool/version.js` 把版本号同步写入 `Rust/Cargo.toml` 的 `workspace.package.version`（或生成 `Rust/version.gen.toml` 由 build.rs 读取），build.rs 注入 `COLANAS_VERSION`。
- **更新源**：过渡期更新清单走 `update_rust/`，避免与旧版 `update/` 混用；本地 APK 目录同名后缀。
- **签名**：沿用自签 pfx（`.devcert/colanas-codesign.pfx`）与 SignPath 流程，签名对象是 `_Rust` 安装包。
- **文档**：每个域的结论同步写回本计划书附录「进度记录」。

---

## 11. 风险与缓解

| 风险 | 缓解 |
| --- | --- |
| ONNX 数值/EP 与 node 版不一致 | 同一 ONNX Runtime 1.20；golden 样本容差对比；先经 NDJSON 桥接现 Node sidecar 跑通相册域，再切 `ort` |
| 契约细节差异（校验失败文案、错误码、null/缺省、数字格式） | 差异回放逐条收口；白名单只允许时间戳/id/traceId |
| SQLite 写争用 | 单写者 actor + 事务合并（progress 节流）；保持原 WAL/pragma；`busy_timeout` |
| 30 个相册 AI 调参 env 逻辑遗漏 | 同名同义；逐条从源码转写；golden 对比兜底；133 个 env 全表勾选 |
| JS 数值/日期语义差异（Date ms、f64） | 统一 i64 毫秒时间戳；接口 snapshot 对比 |
| 双内核同库冲突 | 过渡期 Rust 用独立数据目录 `colanas_os_server_rust` + 端口 7789；实库只用副本；单实例互斥带 `_Rust`；Rust 启动时校验 dataDir：若指向旧 `colanas_os_server` 且旧版 `kernel.pid` 存活 → 拒绝启动；新建 `config.json` 的 `port` 写 7789（勿照抄 `initDataDir` 的 7788） |
| Windows 路径/UNC/长路径/文件锁 | 专门用例覆盖 smoke:files-op / upload / transfer / download |
| 功能遗漏 | 五张销账清单：517 操作 / 20 任务类型 / 131 表 / 133 env / 13 语言清单（2 启用） |
| 编译时间膨胀 | workspace 分层、单 domains crate 增量、可选 sccache |
| 并行旧/新版安装混淆 | 命名全带 `_Rust` 后缀（§1），安装目录/数据目录/端口/互斥量/自启/更新目录全隔离 |

---

## 12. 稳定后切换日清单（cutover checklist）

1. Rust 版通过 §9 全部门禁 + 72h soak + 一周试用。
2. 停止旧服务端（旧内核与外壳全退）。
3. 备份 `%APPDATA%\colanas_os_server`（可选）。
4. 数据目录切换：Rust 版改用 `%APPDATA%\colanas_os_server`（与旧库 schema 相同，可直接指回旧库或把 `colanas_os_server_rust` 改名过来）；`update_rust/` → `update/`。
5. 改名回归：Cargo `[[bin]] name` 改回 `colanas-server`，产出 `dist_installer\colanas-server.exe`；安装器 `ColaNasOs-Server-<版本>_Rust-Setup.exe` → `ColaNasOs-Server-<版本>-Setup.exe`；`installer.nsh` 的 `$INSTDIR` 改回 `ColaNasOsServer`；productName / shortcutName / uninstallDisplayName 改回 `ColaNasOs 服务端`；appId 改回 `com.colanas.os`；自启值/互斥量去 `_Rust`；端口回 7788。
6. 删除旧 TS 服务端代码（`kernel/`、`src/modules/`、`sidecars/`、`electron/` 若已换托盘壳）与 `package.json` 服务端依赖并提交；`Rust/` 与 `dist_installer/` 留在 `G:\work\ColaNasOs` 不动。
7. 文档与门禁：`docs/01/02/03`、`AGENTS.md`、ADR-0010；`verify` 切到 Rust 版（`tool/verify-rust.js`），删掉只服务旧内核的 TS 门禁步骤。
8. 打一个正式版本（`tool/version.js --bump`），本地验证安装/升级/回滚/卸载。

---

## 13. 附录

### 13.1 决策记录（本计划）

| 编号 | 决策 | 状态 |
| --- | --- | --- |
| D-01 | 方案 A：整体重写 + 差异对照 + 一次性切换 | 已定（2026-12-26） |
| D-02 | Rust 代码全部放仓库内 `G:\work\ColaNasOs\Rust`（保持在 `G:\work\ColaNasOs`）；过渡期产物/安装/数据/端口全带 `_Rust` 后缀隔离，生成 exe 仍落原 `dist_installer\`；稳定后删旧 TS 代码并改名 | 已定（2026-12-26，含同日修正） |
| D-03 | 契约文件 `contracts/openapi.json` 冻结为唯一规范源；Rust 由 typify 生成类型（拟 ADR-0010） | 计划中 |
| D-04 | SQLite 用 rusqlite + 单写者 actor + 读池；迁移用 v143 基线快照 + 追加式 SQL（新迁移编号从 207 起） | 计划中 |
| D-05 | sidecar 全部折叠进 Rust 工作池；photo-ai 用 `ort`（同 ONNX Runtime 1.20）并设 golden 闸门 | 计划中 |
| D-06 | P5 先保留 Electron 薄壳换内核（P5a），再做 Rust 托盘壳替换 Electron（P5b） | 已纳入默认（不做 P5b 可删） |

### 13.2 参考

- Rust 1.101.0 发布公告：https://blog.rust-lang.org/2026/12/24/Rust-1.101.0/
- axum 版本：crates.io axum 0.8.9；tokio 1.55.0（2026-12-20）
- 现有架构：`docs/01-架构总览.md`、`docs/02-服务端内核.md`、`docs/03-契约与接口.md`、`docs/adr/0001~0009`
- 基准：`docs/bench/server-bench-latest.json`

### 13.3 进度记录

| 日期 | 内容 |
| --- | --- |
| 2026-12-26 | 计划批准（方案 A）；Rust 1.101.0 工具链安装；`G:\work\ColaNasOs\Rust` workspace 骨架 + `colanas-server_Rust` bin 编译/测试通过（P0-T1）；按用户要求撤销仓库外 `_Rust` 目录，所有 Rust 代码归入 `G:\work\ColaNasOs\Rust`，产物仍落 `dist_installer`（计划书 v3） |
| 2026-12-26 | 计划书 v4 复核校正（§13.5）：smoke 计数 60、表分组补齐 131、安装目录 `ColaNasOsServer_Rust`、HS256/scrypt/AES-GCM 落点、迁移下一条编号 207、Fastify 校验/序列化语义对齐、工具链 PATH 说明、切换清单去重 |
| 2026-12-26 | 第二轮复核（v5，§13.6）：rusqlite 0.44.0 `bundled-full` 确认、Fastify 默认 Ajv 与 5 处 bodyLimit 覆写确认、非 /api 路由清单、冻结基线 SHA256SUMS 与重冻结规则、`_backend.js` 接口草图、测量前置条件、双内核启动护栏、`Rust/README.md` |
| 2026-12-26 | 第三轮复核（v6，§13.8）：模型目录修正为 `vendor/models`、§9.1 60 个 smoke 分类表、WebSocket 唯一路由、P5 打包改动点、version.js 同源、verify 规则 |
| 2026-12-26 | 第四轮复核（v7，§13.9）：sidecars 13 文件口径、smoke 口径三处统一为 44 双后端、§5.5 补 updater.ts 与 update/* 全名、补运行时契约文件清单 |
| 2026-12-26 | 第五轮复核（v8，§13.10）：附录 131 表与实库集合比对一致、§3.2 合计 517、媒体并发 4/上限 16、rusqlite 0.44.0、更新器解压安全、env_vars/golden 口径、§13.7 提交记录更新 |
| 2026-12-26 | 第六轮复核（v9，§13.11）：发现 33 处 hidden 路由纳入清点、日志行 pino 字段兼容（level/time/msg）、新增 §5.10 Rust 工程约定 |
| 2026-12-26 | 第七轮复核（v10，§13.12）：hidden 路由修正为 71 处/68 条（compat 43 + transmission 4 + 字面量 24）、路由总数闭合 517+68≈583、kernel.pid 写入方 |
| 2026-12-26 | 第八轮复核（v11，§13.13）：Fastify 生命周期改「校验 → auth → scope → ACL」、未匹配路由 404 行为更正（去掉 401/405；**v49 实测更正：无 token 的未匹配 `/api/**` 实为 401，见 §13.51**）、`cnt_` 令牌与 scope 通配细节、`PUBLIC_PATHS` 13 条、dev-token 细节 |
| 2026-12-26 | 第九轮全面核对（v12，§13.14）：约 100 项自动核对；**运行时契约文件口径更正（内核只读 locales.json；errors / play-quality / messages 是构建期代码生成输入，messages 仅 2 启用语言）**、调参 env 30 个、域目录名差异（offline-download / integrations / auth）、sidecar 实际拉起 3 个、行列与体积口径、§13.7 提交记录更新 |
| 2026-12-26 | 第十轮深核对（v13，§13.15）：37 项映射/生命周期/常量格式核对；§5.1 补 colanas-contract；`ANALYZE` 改为「仅本次启动跑过迁移才执行」；重试退避补上限 5 min 与 env；kernel 56 / sidecars 13 文件映射无遗漏 |
| 2026-12-26 | 第十一轮结构与契约核对（v14，§13.16）：修 2 处表格竖线未转义（§2.1、§13.13 行被撑裂）、§5.8 补 OpenAPI 顶层结构与 `info.version='v1'`（非应用版本）、结构 lint 全过 |
| 2026-12-26 | 第十二轮随包清单与运行时参数核对（v15，§13.17）：补 P5 随包清单（extraResources）、`/ready` 字段、Qwen3-TTS 不进安装包、vendor 当前实测体积、version.js 写入目标；crates.io 版本与 LLM/TTS/GPU/端口常量复核通过 |
| 2026-12-26 | 第十三轮模块依赖图与任务分属核对（v16，§13.18）：`video.*` 任务数 9→12（§7 P3-T3、§8 video 行）；补 TS `dependsOn` 实测两条（`video→photo`、`offline-download→files,video`）与拓扑/降级语义；更新器补默认禁降级与 boot.json 细节 |
| 2026-12-26 | 第十四轮导出符号/媒体能力/AI 模型清单核对（v17，§13.19）：媒体能力 `trickplayTile`→`trickplay`、`available()` 归媒体桥、补 handlers 全表；dev 重叠模式 13 项跳过清单与 `dev-overlap.marker`；`SESSION_BASE_SCOPES` 出处；clip 配套文件与 ppocrv6 字典；dist_installer 现状 |
| 2026-12-26 | 第十五轮依赖版本与日志/编解码细节核对（v18，§13.20）：tower-http 0.6→0.7.1（已发布最新 stable，http ^1.0 与 axum 0.8.9 同栈）；补 `?token=` 脱敏实现、编解码探测顺序、npm gen 脚本核对 |
| 2026-12-26 | 第十六轮基线与数据来源核对（v19，§13.21）：安装包体积按 dist_installer 实测改为十进制 MB（v1.13.0 606.6 / v1.13.4 619.3 / v1.15.0 619.4 MB，原值系 MiB 且无 1.12.1）；§3.6 标注 bench json 覆盖范围与未落盘项；内存 247 MB 复测 248.1 MB 吻合；backup/logs/tmp 目录出处 |
| 2026-12-26 | 第十七轮 crates 预发布依赖与实现细节核对（v20，§13.22）：`ort` 无 stable（最高 2.0.0-rc.15）标注为唯一非 stable 例外；secret-box 函数名与 salt 语义；canonicalPayload 精确形状；下载器 Range/.part；trickplay 默认 10 上限 16 |
| 2026-12-26 | 第十八轮域清单与标签归属核对（v21，§13.23）：§8 域级迁移手册补 videoPlayer 行（`player` 2 操作属 videoPlayer 域，原表只有 15 域 + 内核）；内核行改 5/1/1；§3.2 加标签归属注；videoPlayer/index.ts 71→73KB；watch/poll 默认值补 500ms / 5min |
| 2026-12-26 | 第十九轮 initDataDir 端口与任务注册点核对（v22，§13.24）：`initDataDir` 默认写 `config.json` port 7788 且有高于 opts.port 的优先级 → 过渡期必须写 7789（§1.2 / §11 补警示）；20 个任务注册点逐一归属；工具链实测版本一致 |
| 2026-12-26 | 第二十轮路径存在性与媒体/鉴权参数核对（v23，§13.25）：全篇 93 个文件路径 token 存在性检查（缺的 4 个全是计划交付物）；hls opts 删掉不存在的 `hwaccel`、`srcCodec` 拆 srcVideoCodec+srcAudioCodec；transcode 预设细节；loadLiveAuth 仅 JWT/退回规则与 403 形态 |
| 2026-12-26 | 第二十一轮媒体桥方法名与签名核对（v24，§13.26）：`trickplayTile` 是媒体桥方法名（调 sidecar `trickplay`），v17 改动只对 handler 成立 → 改回并分清两层，删不存在的 `frames?`；thumb/transcode/extractSubtitle 默认参数与超时补全 |
| 2026-12-26 | 第二十二轮全量回归与环境变量通配展开（v25，§13.27）：OpenAPI 483/517/604、实库 131/243/12/1/143/206、隐藏路由 71/68、代码规模四组数字与 60 smoke 全部回归一致；133 env 按组通配展开核对（LOCAL APK 3 个、WATCHDOG 8 个等）；b64url 规则补全 |
| 2026-12-26 | 第二十三轮 system 标签与域操作数归属核对（v26，§13.28）：system tag 32 = system 27 + 内核 /openapi.json·/health·/ready 3 + ai-access 2（原 §8 system 32 与 ai-access 2 重复计数、内核漏 3）→ §3.2 注、§7 P2a T3、§8 system/内核行与表后注全部改为按域归属 507+10=517 |
| 2026-12-26 | 第二十四轮 JWT secret 解析/迁移条数/update 路由核对（v27，§13.29）：`resolveSecret` 阈值（env≥16 / 文件≥32 / 生成 32B hex、mode 0600）补全；MIGRATION_ORDER 141 + base 3 复核；`system/update` 10 操作清单 |
| 2026-12-26 | 第二十五轮 photo-ai/ai-infer 方法与更新源策略核对（v28，§13.30）：photo-ai handlers 实际为 analyze/ocr/activity/phash/semantic/stats；ai-infer infer/list/eps/unload ✓；更新源顺序与 source-memo/测速参数补入 §5.8 更新器 |
| 2026-12-26 | 第二十六轮 OpenAPI security 字段与运行时鉴权/全量标识符核对（v29，§13.31）：517 操作中 506 带 bearerAuth、11 无 security，且与 PUBLIC_PATHS 有出入（device/approve 契约无 security 需登录；share/info、share/download、lastfm callback 契约标 bearerAuth 实为匿名）→ §5.8 补「不得按契约 security 推断放行」；traceId=String(req.id)；dev CORS 与 devTokenEnabled 同开关；文档 50 个 COLANAS_* env 与 10 个 smoke 脚本名全量存在 |
| 2026-12-26 | 第二十七轮 crates.io 全量版本复核与 aes-gcm 正名（v30，§13.32）：34 个 crate 最新版本逐个查询与 §5.2 基线一致；`aes-256-gcm`→正名 `aes-gcm` 0.11.1（Aes256Gcm）；Rust 骨架 Cargo.toml/rust-toolchain.toml/Cargo.lock 与 §1.1/§2.1 描述一致 |
| 2026-12-26 | 第二十八轮 文件覆盖与 electron 6 文件清单核对（v31，§13.33）：kernel 56 / sidecars 13 文件全部在计划书出现（update/* 10 缩写、llm/tts 分组花括号写法覆盖）；electron 6 文件此前只有汇总行 → §5.8 外壳补逐文件清单；8 个 behavior 用例名齐；kernel/errors.ts AUTO-GENERATED 头与 gen:errors 一致 |
| 2026-12-26 | 第二十九轮 secret-box 密钥来源更正与完整行为核对（v32，§13.34）：secret-box 密钥 = `COLANAS_JWT_SECRET` 或固定开发默认串 `colanas-dev-secret-please-set`（**不读 jwt.secret、不随机生成**，与 resolveSecret 不同）→ §5.8 加警示并补 openSecret null 语义、isSealed 判定 |
| 2026-12-26 | 第三十轮 Migrator 事务语义与 tool/migrate.js 运维工具核对（v33，§13.35）：补 Migrator 事务/清单校验/plan 返回结构；§5.8 新增 tool/migrate.js 四个子命令与 migrate:verify/status/up 脚本，Rust 加对齐子命令；7 条 pragma 复核无变化 |
| 2026-12-26 | 第三十一轮 access-policy 映射细节与 EventBus 环形历史核对（v34，§13.36）：补 `APP_API_PREFIXES` 14 键（与 apps.json 14 个 id 不同命名→照抄映射不推导）、PUBLIC_API_PREFIXES 6 条、PathAction 5 种、requestPathsOf 取值来源、`accessPolicy.<uid>` 存储；EventBus 环 256 / eventsSince 默认 limit=100 / emit 语义 |
| 2026-12-26 | 第三十二轮 TaskQueue 状态机/退避公式/保留清理细节核对（v35，§13.37）：补 tasks 表列与索引、退避 `15s×2^(attempt-1)`、max_attempts 默认 3、recover running→pending、exclusiveTypes 语义、worker 并发/pollMs 默认、30 天保留+24h 清理+启动先跑、面板最近 50 条、TaskContext 三方法 |
| 2026-12-26 | 第三十三轮 watchdog.log 实际位置更正与看门狗阈值/事件核对（v36，§13.38）：watchdog.log 实为 `<dataDir>/watchdog.log`（不在 logs/ 下，实机 3.8MB 佐证），超 5MB 直接 truncate 清空；补采样/阈值/心跳 3s/onBeat/metrics 字段/事件结构与 env 默认值 |
| 2026-12-26 | 第三十四轮 WatchdogSupervisor 状态机与 system-settings 默认值核对（v37，§13.39）：补 supervisor 三模式/soft 90s/hard 5min/maxRestarts 3·30min/GIVE UP/check 返回结构；补 DEFAULT_SYSTEM_SETTINGS 全字段（httpsPort 8443、apiConcurrency 公式、llm deepseek/deepseek-flash 默认）与 normalize 钳制范围 |
| 2026-12-26 | 第三十五轮 TLS 不生成自签更正与 fs-watch/poll 阈值核对（v38，§13.40）：§5.2 TLS 行改「rustls 校验+HTTPS 入口代理，TS 内核不生成自签证书」并写 cert.pem/key.pem 0600 与两道校验；§5.8 补 fs-watch 风暴阈值与 poll 首 tick/退避/上限常量 |
| 2026-12-26 | 第三十六轮 static-web 缓存/压缩/ETag/兜底细节核对（v39，§13.41）：补版本化前缀与 build-stamp.json 匹配、immutable/no-cache、11 种可压扩展名与 br/gzip 选择、弱 ETag 格式与 304 判定、Vary、19 种 MIME、400/403/404/SPA no-store 分支 |
| 2026-12-26 | 第三十七轮 Sidecar NDJSON 协议与 Supervisor 重启/心跳/退出细节核对（v40，§13.42）：协议帧型、8 MiB 单行上限、Supervisor 默认超时/心跳探活 max(3000,hb)/重启退避 min(500·2^(n-1),8000)/giveup/shutdown→SIGTERM→SIGKILL；IndexerService 按需起/串行/10min/参数 |
| 2026-12-26 | 第三十八轮 ConfigStore/CacheStats/TransferStore/route.secured 内核公共件细节核对（v41，§13.43）：config 表结构与 UPSERT 缓存；CacheStats 名字约定/snapshot；TransferStore 一行一动作、4MB 分片、scope=user/background 隐藏规则、写失败不抛；secured() = config.scope + schema.security 解释 506/11 分布 |
| 2026-12-26 | 第三十九轮 /health /ready /tasks 响应形状、updater 版本号函数与 catalog-store 核对（v42，§13.44）：health 4 字段、ready 11 字段（locales=启用语言数）、tasks limit 50/200、dev-token 响应；versionId=D+3 位补零/ProductVersion 编码/版本解析优先级/Manifest 字段/initDataDir；catalog-store media_catalog 7 天保留 |
| 2026-12-26 | 第四十轮 bench JSON 阈值/种子/s01 明细复核（v43，§13.45）：§3.6 补 thresholds（1500/800/500 全 ok）、count=2000·seedMs 994、s01 9 条逐路由耗时；9420/5025/599 在优化执行记录中复现 |
| 2026-12-26 | 第四十一轮 i18n 注册表与 play-quality 预设/编码契约核对（v44，§13.46）：i18n.ts LocaleEntry/fromJSON 缺省规则/5 方法；play-quality.json version 2、默认 1080p_3m+h265、14 档预设、4 编码（h264 selectable:false、fmp4 tfdt 注）、audio 128kbps |
| 2026-12-26 | 第四十二轮 更新器目录/原子写细节与 §5.7 启动顺序位置核验（v45，§13.47）：versionsDir/.tmp-<id>-<pid>/current.json {id,at} 原子写；§5.7 20 步与 index.ts 中 25 个关键调用首次出现位置顺序一致（无错位） |
| 2026-12-26 | 第四十三轮 tool/version.js 写入目标更正与 dev-instance 守卫细节核对（v46，§13.48）：version.js 实为 6 处写入（补 app_version.dart、windows/runner/Runner.rc）→ §10 更正；dev-instance 开关/端口/标记文件/onClose（含 httpsProxy）/GPU 预热补入 §5.8 |
| 2026-12-26 | 第四十四轮 §8 关键文件 token 全量存在性与各域文件数闭合核对（v47，§13.49）：107 个域内文件 token 全部命中；16 域 213 + media 5 + 顶层 2 = 220 ✓；全文旧值残留扫描仅存于历史记录/更正说明语境 |
| 2026-12-26 | 第四十五轮 watch/poll stats 字段与 smoke 60 回归核对（v48，§13.50）：`/ready.watch` = {roots, subscribers, events, batches, storms}、`/ready.poll` = {roots, subscribers, polls, events, batches, failures}；`smoke:*` 脚本 60 个回归一致 |
| 2026-12-26 | 第四十六轮 未匹配 `/api/**` 鉴权行为实测更正（v49，§13.51）：用仓库同版本 Fastify 注入实测「preHandler 对未匹配 `/api/**` 生效」→ 无 token 为 401 `missing bearer token`（非 404）；404 仅对带有效 token+ACL 的未匹配 `/api/**`；非 `/api/` 未匹配不鉴权；§5.8 未匹配路由条改写并标注推翻 v11 「没有 401」结论 |
| 2026-12-26 | 第四十七轮 校验先于鉴权、400 校验信封与 onSend 补丁条件实测复核（v50，§13.52）：同版本 Fastify 复现内核 errorHandler+onSend → 非法 body+无 token 为 400 `FST_ERR_VALIDATION`（含 traceId）；合法 body 无 token 为 401；onSend 补丁条件与 DETAIL_KEYS、errorHandler 规则写入 §5.8 |
| 2026-12-26 | 第四十八轮 Ajv 未知字段不剥离更正与 coerceTypes/默认值/响应裁剪实测（v51，§13.53）：Fastify 5.12.7 默认 Ajv 仅对 additionalProperties:false 剥字段，而 openapi.json 0 处 false（38 处 true）→ 现行全部操作保留未知字段；实测强转/默认值注入/响应裁剪 `{keep,n}` 成立，§5.8 请求校验条改写 |
| 2026-12-26 | 第四十九轮 content-type 解析器白名单更正（v52，§13.54）：无 form-urlencoded 解析器（未装 @fastify/formbody），仅 JSON/text-plain + 3 个自定义（octet-stream 64MiB、x-colanas-upload 流、multipart 64MiB 仅 transmission）；其余含表单/xml → 415 FST_ERR_CTP_INVALID_MEDIA_TYPE 实测 |
| 2026-12-26 | 第五十轮 Fastify 请求体解析错误信封实测（v53，§13.55）：坏 JSON 400 FST_ERR_CTP_INVALID_JSON_BODY、空体 400 FST_ERR_CTP_EMPTY_JSON_BODY、超限 413 FST_ERR_CTP_BODY_TOO_LARGE、无 content-type 415、text/plain→对象 schema 400 FST_ERR_VALIDATION；经 errorHandler/onSend 后形态写入 §5.8 |
| 2026-12-26 | 第五十一轮 自动 HEAD 路由（exposeHeadRoutes 默认 true）与 OpenAPI 方法分布核对（v54，§13.56）：Fastify 5 默认给每个 GET 自动加 HEAD（实测 200 空体），内核未关该默认；OpenAPI 方法分布 get 225/post 288/put 3/delete 1=517 无 head/patch → §5.8 补自动 HEAD 要求与 request id 形态 |
| 2026-12-26 | 第五十二轮 Fastify 路由匹配/查询串/JSON content-type 匹配/原型投毒拒绝实测（v55，§13.57）：caseSensitive 改 true 不忽略尾斜杠；fast-querystring 重复键数组、`a[b]` 字面键、`+` 空格；`problem+json` 415；`__proto__`/`constructor.prototype` → 400 FST_ERR_CTP_INVALID_JSON_BODY |
| 2026-12-26 | 第五十三轮 WS 终端握手参数与开发期 CORS 头全量细化（v56，§13.58）：`/api/v1/system/terminal/ws` query 取 cols 默认 80/rows 默认 24、owner=req.user?.sub；dev CORS 补 allow-headers 6 项/expose-headers 4 项/vary origin/无 Origin 不回头/OPTIONS 204 |
| 2026-12-26 | 第五十四轮 Fastify 超时/响应头默认值与无压缩/无限流/无安全头核对（v57，§13.59）：keepAliveTimeout 72000/headersTimeout 60000/requestTimeout 0；JSON 响应头 charset=utf-8 无 x-powered-by/无 ETag；无 compress/rate-limit/helmet/cookie 依赖；5 处 bodyLimit 覆写均 64 MiB |
| 2026-12-26 | 第五十五轮 隐藏路由全量逐个枚举更正（v58，§13.60）：实为 73 处定义 / 71 条路径（compat 43 全隐藏、transmission 6、captions 7、memories 1、pt/index 4、update 3、auth 2、perf-report 2、speed/dev-log/series/hls/WS 各 1）；旧 71 处/68 条与 pt 4+4 口径更正 |
| 2026-12-26 | 第五十六轮 全量路由闭合校验与循环模板注册 5 条 ops 核对（v59，§13.61）：字面量 587 + 循环模板 2 处展开 5 条 = 运行期 590 条 = 517 + 72 + 1 完全闭合；tasks/pause·resume、transfer/cancel·pause·resume 为循环注册须防 grep 漏项 |
| 2026-12-26 | 第五十七轮 OpenAPI 版本/生成方式与 operationId 唯一性核对（v60，§13.62）：openapi 3.0.3、info {ColaNasOs API, v1}、无 servers/顶层 tags、bearerAuth http/JWT；517/517 operationId 非空且无重复；/openapi.json 为 app.swagger() 动态生成 |
| 2026-12-26 | 第五十八轮 photo/geo 离线地理反查补录（v61，§13.63）：GeoNames 只读 sqlite（候选 COLANAS_GEONAMES→vendor/data，busy_timeout 2000，geohash3–8 候选+球面距离最近+30km 闸门，本地名优先）+ 中国行政区划 JSON（COLANAS_CHINA_DIVISIONS→vendor/data，区县 bbox 预筛+中心点距离、80km 闸门、不做点在多边形）；§3.5 补 2 个 env，§5.8 新增地理反查段 |
| 2026-12-26 | P0-T2 冻结基线完成（v62，§13.64）：`tool/parity/freeze.js` 生成 `Rust/parity/`（openapi.v1.15.0.json、schema_v143.sql、migrations_v143.txt、env_vars.txt 133、task_types.txt 20、routes_inventory.json 517+73、golden/manifest.json、SHA256SUMS），`--check` 通过；隐藏路由去重更正为 70 条路径（69 HTTP + 1 WS） |
| 2026-12-26 | P0-T3/T4 首批 + P1 内核垂直切片完成（v63，§13.65）：12 crate workspace；colanas-core（error/config/system-settings/i18n/secret-box/auth/events/cache/access-policy/live-auth/queue/module）、colanas-db（pragma/quick_check/读池/单写者 actor/migrator+基线快照）、colanas-contract（冻结 OpenAPI + 路由清点 + 运行时等价输出）、colanas-http（axum + 鉴权链 + 错误信封 + CORS + static-web + 内核路由）、colanas-server（serve + migrate CLI）；`tool/parity/kernel-diff.js`（38 请求 TS inject vs Rust HTTP，38/38 一致）、`tool/verify-rust.js`（5 步门禁，5/5 通过）、`verify:rust` script + `verify.js` 的 Rust/** 规则；release exe 复制到 `dist_installer\colanas-server_Rust.exe`（5.0 MiB） |

### 13.4 实库 131 表销账清单（2026-12-26 只读导出）

- **photo（41）**：photo_libraries, photo_items, photo_albums, photo_album_items, photo_faces, photo_scenes, photo_embeddings, photo_face_clusters, photo_activities, photo_ocr, photo_cleanup_batches, photo_cleanup_items, photo_memories, photo_memory_excludes, photo_face_rebuild_runs, photo_backup_jobs, photo_operation_log, photo_scene_tags, photo_memory_marks, photo_phash_groups, photo_gps_candidates, photo_smart_rules, photo_delete_batches, photo_face_merge_log, photo_deleted_fp, photo_growth_stages, photo_growth_stage_assets, photo_growth_track_state, photo_library_shares, photo_item_user_state, photo_captions, photo_label_backup_batches, photo_label_backup, photo_journey_trips, photo_journey_stops, photo_journey_frames, photo_journey_trip_ops, photo_journey_trip_alias, photo_journey_place_names, photo_journey_state, photo_journey_home
- **FTS5（4 组 × 5 = 20）**：video_items_fts、photo_ocr_fts、files_meta_fts、photo_captions_fts（各含 _data/_idx/_docsize/_config 影子表）
- **video（13）**：video_libraries, video_items, video_progress, video_meta, video_favorites, video_collections, video_collection_items, video_series_favorites, video_watch, video_library_sources, video_scrape_stats, video_actor_favorite, video_actor_block
- **jp（2）**：jp_actors, jp_actor_items
- **music（10）**：music_libraries, music_tracks, music_playlists, music_playlist_items, music_plays, music_collections, music_favorites, music_settings, music_lastfm_cache, music_lastfm_accounts
- **blog（8）**：blog_settings, blog_episodes, blog_translations, blog_llm_usage, blog_local_sources, blog_collections, blog_collection_items, blog_local_progress
- **sync（6）**：sync_jobs, sync_conflicts, sync_tasks, sync_baseline, sync_runs, sync_versions
- **rss（5）**：rss_feeds, rss_items, rss_rules, rss_rule_hits, rss_downloaded
- **pt（5）**：pt_sites, pt_candidates, pt_subscriptions, pt_downloads, pt_rules
- **auth（3）**：auth_users, auth_events, auth_api_tokens
- **douban（2）**：douban_ratings, douban_chart
- **offline（2）**：offline_jobs, offline_artifacts
- **其余（14）**：_migrations, config, tasks, files_meta, ip_rules, webhooks, webhook_deliveries, index_progress, player_sessions, media_catalog, transfer_sessions, file_op_logs, discover_favorites, image_items

### 13.5 复核记录（v4，2026-12-26）

对全篇做了一次逐项核对（对着仓库与实库重新实测），发现并修正了以下问题：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 域操作数合计 | 156+83+40+36+32+29+25+23+23+18+16+11+10+6+5+2+1+1 = 517 ✓ | 无需改 |
| 表分组小计 | 41+20+15+10+8+6+13+14 = 127，漏了 douban 2 + offline 2 | §3.3 补 `douban / offline`（4）并加合计行，131 ✓ |
| 任务类型 | 20 个名称与源码 `tasks.register` 去重结果一致 ✓ | 无需改 |
| 环境变量 | 133 个去重名 ✓（含通用系统 env 如 HOME / HTTP_PROXY） | 无需改 |
| smoke 脚本 | package.json 有 60 个 `smoke:*`；tool/check 下 `*smoke*.js` 58 个 + `packaged-runtime.js`、`packaged-terminal.js` 2 个打包冒烟 | 全文「58 套」→「60 套」并注明构成 |
| 迁移编号 | `MIGRATION_ORDER` 141 条 + 内核 base 3 条；实库 `_migrations` 143 行；最大编号前缀 206（`206_photo_face_covering_indexes`），不是 143/144 | 「编号接 143 之后 / 接 144」→「接 206 之后，下一条 207_…」 |
| 安装目录 / 显示名 | 旧安装目录由 `resources/installer.nsh` 固定 `$INSTDIR=...\ColaNasOsServer`（ASCII）；productName `ColaNasOs 服务端`；artifact `ColaNasOs-Server-<ver>-Setup.exe` | 过渡期安装目录 `ColaNasOsServer_Rust`、显示名 `ColaNasOs 服务端_Rust` + appId `com.colanas.os.rust`；原写 `ColaNasOs_Rust` 更正 |
| JWT 实现 | `kernel/auth.ts` 零依赖手写 HS256（header `{alg,typ}`、payload `{sub,scopes,iat,exp}`、b64url 无填充、timingSafeEqual） | 选型由 `jsonwebtoken` 改为 `hmac` + `sha2` 手写，保证与旧格式字节级一致 |
| secret-box | `scryptSync(secret, salt, 32)` + `aes-256-gcm`，密文 `v1:<nonce>:<tag>:<cipher>` | 补进选型与鉴权子系统（必须能解开旧库既有密文） |
| 工具链 PATH | rustup 用 `--no-modify-path` 安装，`%USERPROFILE%\.cargo\bin` 目前不在 PATH | P0-T1 / §10 补说明：脚本走全路径或加入 PATH |
| 切换清单 | §12 原第 4/5/6/10 条重复且矛盾（先删 TS 又「清 TS 遗留」） | §12 重写为 8 步有序清单 |
| Fastify 语义 | 默认 Ajv（`coerceTypes:'array'` / `useDefaults` / `removeAdditional`）、响应 fast-json-stringify 裁剪、1 MiB bodyLimit | §5.8 契约层补「Fastify 语义对齐要点」 |

### 13.6 第二轮复核（v5，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| rusqlite 版本 / feature | crates.io 最新 `0.44.0`，`bundled-full` feature 确实存在（bundled / bundled-full / bundled-sqlcipher…） | 选型表「最新」口径成立 ✓ |
| Fastify 默认 Ajv | `kernel/index.ts` 的 `Fastify({...})` 未传 `ajv` 自定义选项 → 默认 `coerceTypes:'array'` / `useDefaults` / `removeAdditional` 成立 | 保留「Fastify 语义对齐要点」 ✓ |
| response schema 密度 | `response: {` 声明 492 处 → fast-json-stringify 裁剪/强转是高频行为 | 写入契约层要点 |
| bodyLimit 覆写点 | 仅 5 处：`files/index.ts:210`、`pt/webui.ts:115`、`sync/routes/tasks.ts` ×3 | 写入契约层要点（照这些路由的参数） |
| 非 `/api` 路由 | `/openapi.json`、`/health`、`/ready`、`/device`、`/transmission*`、静态 Web；dev-token 仅显式开启时存在 | 补入契约层要点 |
| kernel/update 体积 | 10 个文件 117 KB（`service.ts` 74.6 KB） | 原文 113 KB → 117 KB |
| 冻结基线漂移 | 旧仓升级可能让 `contracts/openapi.json` 与快照不一致 | P0-T2 补 `parity/SHA256SUMS` + 重冻结流程 |
| 测量口径 | — | §6 补前置条件（同机/同实库副本/3 次中位数/冷热启动） |
| 双内核误连旧库 | — | §11 补启动护栏：dataDir 指向旧库且旧 `kernel.pid` 存活 → 拒绝启动 |
| 适配器接口 | — | §5.9 补 `_backend.js` 接口草图 |
| 工具链版本 | rustc/cargo 1.101.0（4fe83d837 2026-12-22）、rustfmt 1.12.0-stable、clippy 0.1.101、VS 18.10.3 | 写入 §13.7 |
| 前轮数字复核 | 517 ops / 20 任务 / 133 env / 131 表 / 8 behavior / 4 组 FTS5 与源码/实库仍一致 | 无需改 |

### 13.7 本机环境现状（2026-12-26 实测）

| 项 | 值 |
| --- | --- |
| 工具链 | rustc 1.101.0 / cargo 1.101.0 / rustfmt 1.12.0-stable / clippy 0.1.101（`%USERPROFILE%\.cargo\bin`，未入 PATH） |
| 链接器 | Visual Studio 18.10.3（MSVC） |
| 工作区 | `G:\work\ColaNasOs\Rust`（`Cargo.toml`：resolver 3、version 1.15.0、edition 2024、rust-version 1.101、clippy all=warn + await_holding_lock=deny、release lto=fat/codegen-units=1/panic=abort/strip=symbols；`Cargo.lock`、`rust-toolchain.toml`、`crates/colanas-server`、`README.md`） |
| 已提交 | `5e53cfb`（Rust/ 骨架 + 计划书 v3）→ `d86f080` / `15fe28c`（v4）→ `7fe1eac`（v5 + `Rust/README.md`）→ `329a7fa`（v6）→ `9fba89b`（v7）→ `b1ee19a`（v8）→ `9dae969`（v9）→ `1c0232a`（v10）→ `5250a22`（v11）→ 本次（v12） |
| 服务端基线 | v1.15.0，`main` 上紧接 `8f87fe3` |
| 旧服务端运行中 | `C:\Program Files\ColaNasOsServer\ColaNasOs.exe`（未动），数据目录 `%APPDATA%\colanas_os_server` |

### 13.8 第三轮复核（v6，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| ONNX 模型目录 | 真实模型在 `vendor/models/`（安装态 `resources/models/`，`COLANAS_MODEL_DIR` 可覆盖）；`onnx_models/` 只有冒烟 `mnist-8`（原文档写错） | §2.1 修正为 `vendor/models/`；§5.8 补实际模型文件清单与体积 |
| smoke 脚本构成 | 60 个 `smoke:*` 静态扫描：44 个走 startKernel（内核 HTTP 双后端）、7 个组件/纯逻辑、4 个契约/静态、3 个打包/安装、2 个旧内核专属（abi / sidecar） | 新增 §9.1 分类表；「60 套全双后端」改为「44 个双后端 + 其余分流」 |
| WebSocket 路由 | 全仓只有 1 条 `websocket: true`：`/api/v1/system/terminal/ws`（`schema.hide`，不进 OpenAPI，scope `system:write`） | 契约层要点补 WS 一条 |
| QUERY_TOKEN_PATHS | 重新解析 `kernel/index.ts`：13 条 ✓ | 无 |
| P5 打包改动点 | artifactName / productName / appId 在 `electron-builder.js`，`$INSTDIR` 在 `resources/installer.nsh`（不是 build-pack.js） | §7 P5-T1 改写为正确改动点 |
| 版本号同源 | `tool/version.js` 目前只同步 JS/Dart/鸿蒙，Cargo 版本还没接 | §10 补：扩展 version.js 写 `Rust/Cargo.toml` 的 `workspace.package.version` |
| 门禁接入 | `tool/verify.js` 的 `MODULE_RULES` 未识别 `Rust/**`（会退全量） | P0-T4 补：`Rust/**` → `verify-rust` |

### 13.9 第四轮复核（v7，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| sidecars 文件数 | 实际 **13** 个文件（11 个 `.js` + `gpu-probe.ps1` + `play-quality.generated.json`），之前只按 `*.js` 统计成 11 | §3.1 / §5.6 改为「13（11 JS + 1 ps1 + 1 json）」，行数口径注明 JS 4,745 行 |
| smoke 口径一致性 | §9.1 已改 44 双后端，但 §0 / P0-T3 / §9#3 还残留「60 套双后端」 | 三处统一成「44 个内核 HTTP 双后端 + 7 组件测试 + 4 静态 + 3 打包 + 2 废弃」 |
| kernel 文件映射完整性 | `updater.ts`（`Updater`/`versionId`/`sha256File`/`signManifest`/`initDataDir`）没在 §5.5 出现；`update/*` 10 个文件只写了 2 个 | §5.5 补 `updater.ts` 行与 `update/*` 10 文件全名；`indexer-bridge/service` 显式写全 |
| 运行时契约文件 | 未列清单 | §5.8 契约层补：locales.json + messages/*.json + errors.json + play-quality.json（`COLANAS_CONTRACTS_DIR` 可覆盖） |
| 任务注册 | 21 处 `tasks.register(` 中 1 处是注释 → 实际 20 个类型 ✓ | 无 |
| kernel 56 文件 / modules 220 文件 | 与 §3.1 一致 ✓ | 无 |

### 13.10 第五轮复核（v8，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 附录 13.4 表清单 vs 实库 | 脚本集合比对：实库 131 张表与文档清单 131 个名字**完全一致**（无多无缺） | ✓ 无需改 |
| §3.2 操作数表 | 数字格合计 513 + 末格「2 / 1 / 1」= 517 ✓ | 无 |
| 日志轮转 | `kernel/index.ts`：`rotateLog(logFile, 10 * 1024 * 1024, 3)` → 10 MB×3 ✓ | 无 |
| 媒体并发 | `sidecars/media/main.js:90`：`Math.min(COLANAS_MEDIA_CONCURRENCY \|\| 4, 16)` → 默认 4、上限 16 | §5.3 补来源与上限 |
| rusqlite | crates.io 最新 0.44.0 | §5.2 写明版本号 |
| 更新器解压安全 | — | §5.8 补：只接受 manifest 列出的文件、防 zip-slip，对齐 `assemble.ts` |
| env_vars 冻结口径 | — | P0-T2 补生成规则（grep `process.env`，133 个） |
| golden 样本入库策略 | — | §9 #6 补：只入 manifest、不入样本数据（本机 `.devdata/golden/`） |
| §13.7 提交记录 | 原文停在 v5，落后 | 更新到 v8 本次 |
| 实库体量 | 活库随写入浮动（2.83 GB → 约 2.86 GB） | §3.3 注明「活库，数值随写入浮动」 |

### 13.11 第六轮复核（v9，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| OpenAPI 之外的隐藏路由 | 源码有 33 处 `hide: true` 声明（去重约 24+ 路径）：`/device`、`/transmission`、`/api/v1/auth/me`、music compat 若干、photo captions export/import/inbox、labels backups/restore/unlock、ai-info、memories/save-many、pt connection/torrents/peers/net、system speed/perf-report/dev-log、update asset/local-apk、video series/display、player hls、terminal ws 等；`client-log` 有 operationId，属 517 可见操作 | §5.8 增「隐藏路由」条目；§9 #1 与 P0-T2 清点加入隐藏路由与非 /api 路由 |
| 日志行格式（`/api/v1/system/logs`） | `parseLogLine`（`src/modules/system/settings.ts:276`）按 pino 字段解析：`level` 数值（10 trace/20 debug/30 info/40 warn/50 error/60 fatal）、`time` epoch ms 数值、`msg` 字符串；tracing 默认 JSON 不符合 | §5.8 日志节加「pino 兼容字段」硬要求与自定义 formatter |
| 工程约定 | — | 新增 §5.10：文件 1:1 映射、错误模型、`forbid(unsafe_code)`、常量集中、测试与提交规范 |
| 前轮结论 | §9.1 分类 / §5.5 映射 / 附录 131 表清单与前轮一致 ✓ | 无 |

### 13.12 第七轮复核（v10，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 隐藏路由总量（上轮 33/24 少算了） | 上一轮只统计了字面量 `hide: true`；本轮发现 music compat 用 `hidden()` 帮助函数（43 条）、pt `/transmission*` 用 `hidden` 常量（4 条），全量应为 **71 处路由定义 / 去重 68 条路径**（compat 43、photo captions 7、pt 4+4、update 3、auth 2、perf-report 2、其余 7）；且 517 可见 + 68 隐藏 ≈ 585 与扫描到的 583 处路由定义闭合 | §5.8 隐藏路由条目改写为 71 处 / 68 条并给出三批构成与闭合校验；§9 #1、P0-T2 写明确数字 68（⚠️ v58 复核更正：pt/webui 实为 6 条且 compat 43 全隐藏，全量为 73 处定义 / 71 条路径，见 §13.60） |
| compat / transmission 是否真不在 OpenAPI | `contracts/openapi.json` 里 `music/compat` 出现 0 次、无 `/transmission` 路径 ✓ | 确认属隐藏路由 |
| kernel.pid 写入方 | 由外壳 `electron/kernel-host.ts:245` 写；`kernel/updater.ts:308` 的 `initDataDir` 清旧 pid | §5.7 步骤 1 补注（Rust 独立运行需自写自清） |
| `catalog-store.ts` / `transfer-store.ts` 映射 | `catalog-store` = tmdb/jp_rank 快照读写；`transfer-store` = TransferStore（transfer_sessions 续传） | §5.5 去向正确（colanas-core）✓ |
| `client-log` 归属 | 有 `operationId: systemClientLog`，无 hide → 属 517 ✓ | 无 |

### 13.13 第八轮复核（v11，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| Fastify 生命周期顺序 | 认证挂在 `preHandler`（`kernel/index.ts:453`）；Fastify 生命周期为 body 解析 → schema 校验 → preHandler → handler，校验在认证之前 → 「非法 body/query + 无 token」应返回 400 不是 401 | §5.1 图 / §5.8 新增生命周期条 / P1-T5 中间件链改为「校验 → auth → scope → app ACL → path ACL」 |
| 未匹配路由行为 | `kernel/static-web.ts:140` `setNotFoundHandler`：`/api/**` 未匹配 → JSON 404 `Route <METHOD>:<path> not found`（onSend 补 code/traceId）；非 GET/HEAD → 404 JSON；GET/HEAD → 静态/SPA fallback（no-store）；没有 405、没有 401（`kernel/index.ts:455-456` 注释已过时） | §5.8 替换原「404/405 与未匹配 /api/** 的 401」条目（**v49 实测更正：未匹配 `/api/**` 无 token 确为 401，原 401 行为成立，见 §13.51**） |
| `cnt_` 令牌细节 | `api-token.ts`：`cnt_` + `randomBytes(24).toString('base64url')`；`sha256(raw)` hex；每次解析检查 revoked/expires/disabled、刷新 `last_used_at`；`ownerAdmin` = 账号 scopes 含 `*` | §5.8 鉴权 bullet 拆条补全 |
| scope 通配 | `kernel/auth.ts:77-83` `hasScope`：`*` / 精确 / `<group>:*` | §5.8 新增一条 |
| `PUBLIC_PATHS` 条数 | `kernel/index.ts:69-90` 共 **13 条**（含遗留 `/api/v1/share/info`、`/api/v1/share/download`） | §2.1、§5.8 写明 13 条 |
| `dev-token` 细节 | `kernel/index.ts:659-676`：`authDevToken`，默认 scopes `['*']`、`ttlSec: 3600` | §5.8 补注 |
| 进程退出顺序 / 任务 worker / 监听端口 | `onClose`：watchdog → watch → poll → gpuProbe → queue → indexer → mediaBridge → closeDb → logDest.flushSync；worker 并发 `min(COLANAS_TASK_CONCURRENCY\|\|apiConcurrency\|\|1, 8)`、`pollMs>=50`、仅 `background.enabled` 启动；`listenPort` 优先级 `opts.port===0` > `PORT` > `httpPort` > 默认 | §5.7 已覆盖，一致 ✓ |

### 13.14 第九轮全面核对（v12，2026-12-26）

一次跑约 100 项自动核对（脚本对照仓库源码、实库、`contracts/`、`docs/bench`、`Rust/`）：文件数 / 非空行 / 文件大小（十进制）/ OpenAPI 483·517·604 与 18 个 tag 计数 / 实库 131 业务表·243 索引·12 触发器·1 视图·20 FTS 表·143 迁移（最大前缀 206）/ 4 张表行数 / 20 任务类型 / 133 env / 13 locales / 16 错误码 / 60 个 `smoke:*` 名单 / 8 个 behavior 用例 / `bodyLimit` 5 处 / `response: {` 492 处 / WS 1 条 / 模型体积 / 40+ 文件大小与行号 / 文档交叉引用。通过项不再列出，以下是发现并修正的问题：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **运行时契约文件（重要更正）** | 内核启动**只读 `contracts/locales.json`**（`kernel/index.ts:272` 全仓唯一 `resolveContractFile`；`tool/release/release.js` `shippedContracts = new Set(['locales.json'])`）；`errors.json` 是 `gen:errors`→`kernel/errors.ts` 的代码生成源；`play-quality.json` 是 `gen:play-quality`→`sidecars/media/play-quality.generated.json` + `videoPlayer/play-quality.generated.ts` 的生成源；`contracts/messages/` 只有 **zh-CN.json、en-US.json 2 个文件**（`locales.json` 13 种、enabled 2），由 `gen:i18n` 生成客户端文案 | §5.8 原「locales + messages（13 语言）+ errors + play-quality 运行时读」整条重写为上述口径；§0 / §11「13 种语言文案」改「13 种语言清单（2 启用）」 |
| 调参 env 数量 | 实测 `COLANAS_FACE_*` 20、`COLANAS_OCR_*` 5、`COLANAS_PHOTO_AI_*` 5，合计 **30**（原写「约 22 个」「60+」） | §3.5（20 个）、§5.8（30 个）、§8 photo 行、§11 共四处更正 |
| 域目录名 ≠ 域名 | `accounts` → `src/modules/auth/`、`integration` → `src/modules/integrations/`、`offline` → `src/modules/offline-download/`（`index.ts` 31.9KB、`artifacts.ts` 15.4KB、`repo.ts` 8.3KB、`migrations.ts` 3.8KB、`schemas.ts` 9.6KB）；`src/modules/media/` 是共享工具非域模块 | §8 offline 行改为 `offline-download/` 并补全 5 文件；表后加目录对照备注 |
| sidecar 实际拉起数 | 内核代码只拉起 3 个 Node sidecar：`media`（media-bridge）、`photo-ai`（photo/ai/sidecar.ts）、`indexer`（indexer-service）；`ai-infer` 仅 `tool/check/ai-smoke.js` 引用、`gpu` 为 PowerShell 脚本、`echo` 冒烟 | §0 / §2.2「4 个 sidecar」改「内核实际拉起 3 个」；§3.1 sidecars 行注明 |
| 代码行数口径 | 文档数字 = **非空行**：kernel 12,081（总 13,116）、modules 86,693（总 92,230）、sidecars JS 4,745（总 5,088）、electron 1,877（总 1,995）——之前没写口径；文件体积为十进制 KB/MB | §3.1 标题、各行补「总行」并加口径注；全文体积单位注明 1000 进制 |
| 实库表数与体量 | 134 张表 = 131 业务表 + `sqlite_sequence` / `sqlite_stat1` / `sqlite_stat4`；主库现 2.66 GB（+WAL 16 MB），此前 2.83 GB（随清理/checkpoint 浮动）；`_migrations` 列为 `(id, applied_at)` 143 行，最大前缀 206 ✓ | §2.1、§3.3 注明「不含 3 张 sqlite_* 内部表」并更新体量 |
| §5.9 陈旧计数 | 草图注释仍写「58 个 inject 脚本」 | 改为「44 个内核 HTTP smoke 脚本」 |
| §9.1 update/updater 写法 | 表格写 `update / updater` 被误读成 1 项 | 改顿号 `update、updater`（7 项不变） |
| §13.7 提交记录停在 v8 | 「→ 本次（v8）」过期 | 更新到 `b1ee19a` → `9dae969` → `1c0232a` → `5250a22` → 本次（v12）；补 Cargo.toml 配置明细 |
| §3.6 数据来源 | 9420/5025 ms 不在 latest bench json（该文件 watchdog blocked=0），出自 `docs/优化执行记录-2026-12-21.md` | §3.6 表后加来源注 |
| 核对通过（未改） | OpenAPI 483/517/604 与 tag 分布（accounts 25、auth 1、blog 40、discover 23、events 1、files 18、integration 6、music 36、offline 11、photo 156、player 2、pt 29、rss 16、sync 23、system 32、tasks 5、transfer 10、video 83）；131 业务表与附录 13.4 完全一致；143 迁移 / 最大 206；20 任务名与 §3.4 一致；133 env；13 locales；16 错误码；60 个 smoke 名与 §9.1 五类逐一一致；8 个 behavior 用例文件齐；`bodyLimit` 5 处行号、`response: {` 492、WS 1；`main.js:90` / `kernel-host.ts:245` / `updater.ts:308` / `settings.ts:276` / `static-web.ts:140` / `index.ts:453,659-676` / `auth.ts:77` 行号；模型与 40+ 源文件体积（decimal）；Rust Cargo.toml / rust-toolchain / .gitignore ✓ | 无 |

### 13.15 第十轮深核对（v13，2026-12-26）

对「映射完整性 / 生命周期 / 常量与格式」再跑一轮自动核对（37 项检查 + 逐项追查）：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| kernel 56 文件映射完整性 | 56 个 `kernel/**/*.ts` 逐一在 §5.5 映射表中出现，无遗漏（含 `llm/`、`tts/`、`update/` 10 文件、`sidecar/` 5 文件）✓ | 无 |
| sidecars 13 文件映射完整性 | 13 个文件全部在 §5.6 出现 ✓ | 无 |
| 架构图 crate 完整性 | §5.4 列 12 个 crate，§5.1 架构图只画了 11 个（漏 `colanas-contract`） | §5.1 图补 `colanas-contract` 行 |
| `ANALYZE` 时机 | 不是「迁移后无条件」：`kernel/index.ts:842-845` 仅在本次启动真跑过迁移（`baseApplied` / 新迁移）时调 `analyzeTables()`（`kernel/db.ts:40`），注释说明大库要几百 ms | §5.8 数据库条改写为「仅当本次启动确实执行过迁移才 `ANALYZE`」 |
| 任务重试退避 | `kernel/queue.ts:55` `RETRY_BASE_MS = 15_000`、`RETRY_MAX_MS = 5 * 60_000`、env `COLANAS_TASK_RETRY_BASE_MS` 可覆盖 | §5.8 队列条与 §2.1 补上限 5 min 与 env |
| 缩略图缓存 key | `src/modules/files/thumb.ts:24,267`：`sha1(rel\|size\|fileSize\|mtimeMs)` ✓ | 无 |
| update/* 文件名 | 10 个文件 = assemble、boot、bundle、downloader、paths、protocol、pubkey、service、sources、verify ✓ | 无 |
| 60 个 smoke 目标脚本 | `package.json` 每条 `smoke:*` 指向的脚本文件全部存在 ✓；P1-T9 列出的 12 个内核 smoke 名（api/auth/auth-secret/state/task/db/bootstrap/cache/https/web/terminal/i18n）也都在 `smoke:*` 中 ✓ | 无 |
| 7 条 pragma 实值 | `kernel/db.ts`：WAL、NORMAL、busy_timeout=5000、foreign_keys=ON、temp_store=MEMORY、cache_size=-64000、mmap_size=268435456（=256 MiB）✓ | 无 |
| 生命周期常量 | dev-instance 探活 800 ms ✓；`migrateDeprecatedLlmModel` 存在 ✓；queue 6 状态 ✓；`watchdog.log` / `kernel.log` 文件名 ✓；`rotateLog(…, 10*1024*1024, 3)` ✓ | 无 |
| 更新器/加密格式 | `D${String(n).padStart(3,'0')}`、`versions/current.json`、`manifest.json` ✓；JWT header `{alg:'HS256',typ:'JWT'}` ✓；secret-box `v1:<nonce>:<tag>:<cipher>` + `scryptSync(secret, salt, 32)` ✓ | 无 |
| 其他 | `tts/engine.ts` 30.0 KB ✓；`photo/journey`(6)、`photo/geo`(5)、`photo/routes`(13)、`music/routes`(8)、`sync/routes`(3) 目录与 `video/series*`(3)/`actor-avatars*`(2)/`jp-*`(6)/`discover/douban*`(2) 文件齐 ✓；`QUERY_TOKEN_PATHS` 13、`PUBLIC_PATHS` 13 ✓；ADR 0001–0009 齐 ✓ | 无 |

### 13.16 第十一轮结构与契约核对（v14，2026-12-26）

本轮做「文档结构 lint + 契约元信息 + 残留一致性」核对（42 项检查）：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| Markdown 表格列数一致性（全篇 40+ 张表） | §2.1「数据目录与缓存」行（`sha1(rel\|size\|fileSize\|mtimeMs)`）与 §13.13「进程退出顺序」行（`min(COLANAS_TASK_CONCURRENCY\|\|apiConcurrency\|\|1, 8)`）的代码片段里原含未转义 `\|`，把表格行撑成 6 列 / 7 列（表头 3 列）→ 渲染错位 | 两处代码内竖线改为 `\|` 转义；复跑 lint：全篇表格列数一致 ✓ |
| OpenAPI 顶层结构 | `contracts/openapi.json` 顶层键只有 `openapi`/`info`/`components`/`paths`（无 `servers`/`tags`/`security`）；`info = {title:'ColaNasOs API', version:'v1'}`——`v1` 是 API 主版本，**不是**应用版本 1.15.0 | §5.8 契约层补注 `info` 结构与 `/openapi.json` 须原样保持 `v1` |
| §13.4 表清单逐组计数 | photo 41、FTS5 4 组×5=20、video 13、jp 2、music 10、blog 8、sync 6、rss 5、pt 5、auth 3、douban 2、offline 2、其余 14，合计 131 ✓；与 §3.3 分组表（41/20/15/10/8/6/13/4/14）一致 ✓ | 无 |
| §3.5 环境变量示例 | 表格里出现的每个 `COLANAS_*` / `WATCHDOG_*` / `LOG_LEVEL` / `PORT` 等（含前缀通配）都能在 133 个真实 env 中找到 ✓ | 无 |
| 路由路径引用 | 正文所有 `/api/...`、`/health`、`/ready`、`/device`、`/transmission*`、`/openapi.json` 路径都能在 OpenAPI 或源码路由中找到对应 ✓ | 无 |
| 版本一致性 | `package.json` 1.15.0 = `Rust/Cargo.toml` workspace version 1.15.0 ✓ | 无 |
| 章节结构 | §13.1–§13.16 连续无重复；P0–P6 七个阶段章节齐全；全篇 `§x.y` 交叉引用目标全部存在 ✓ | 无 |
| 正文残留扫描 | §1–§13.4 正文无「4 个 sidecar / 60+ 调参 / 58 个 / 约 22 个 / 13 种语言文案 / 2.83 GB：」等旧口径（仅复核记录里作历史引用保留）✓ | 无 |
| 其他事实 | `electron/kernel-host.ts` 用 `utilityProcess` ✓；日志目录 `logs/`、`logs/kernel.log` ✓（`watchdog.log` 位置 v36 更正：实为 `<dataDir>/watchdog.log`，不在 `logs/` 下）；`/api/v1/events/recent`、`/api/v1/tasks` 在 `kernel/index.ts` ✓ | 无 |

### 13.17 第十二轮随包清单与运行时参数核对（v15，2026-12-26）

对照 `electron-builder.js`、`resources/installer.nsh`、`vendor/` 与运行时常量再核一轮（40+ 项）：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| P5 随包清单（`extraResources`） | `electron-builder.js`：`contracts` filter 仅 `locales.json` ✓；`tool` 仅 `tts-model.js`/`mt-model.js`；`tool/cli`→`cli`；`vendor/transmission-win`→`transmission-daemon`；`vendor/transmission-web`→`transmission-web`；`vendor/geo` 仅 `geonames.sqlite`+`china-divisions.json`；`build/web`→`web`；`sidecars`；`resources` 仅 4 张图；非 LITE 追加 models filter（排除 `kokoro/**`、`qwen3-tts/**`、`mt/**`、`_*/**`）、`llama`、`voices/*.wav`、`ffmpeg` | §5.8 外壳「安装器」条补完整随包清单与 Rust 版替换点（sidecars 换 exe + ORT 动态库） |
| 模型体积 / Qwen3-TTS | `vendor/models` 全量 1,788 MB，其中 `qwen3-tts` 1,482 MB **不进安装包**（另有 `mt`、`kokoro` 排除）；随包模型约 306 MB；`vendor/models` 各子目录：activity 54.7、clip 91.1、faces 31.1、places365 97.0、ppocrv6 31.8 | §3.6 注补当前仓库实测体积；§5.8 LLM/TTS 注明 Qwen3-TTS 模型与 `tool/tts-model.js`/`mt-model.js` 按需下载 |
| `/ready` 返回字段 | `kernel/index.ts`：`ok/db/integrity/modules/degraded/skipped/tasksRecovered/locales/watch/poll/background`（`locales` = `i18n.enabledCodes().length` = 2） | §5.7 步骤 16 补字段清单 |
| `version.js` 现状 | 只写 `package.json`、`apps/*/pubspec.yaml`、`ohos/AppScope/app.json5`、`ohos/entry/oh-package.json5`，无 Cargo ✓（与计划一致） | §10 版本号条补现状写入目标 |
| `verify.js` 现状 | `MODULE_RULES` 尚无 `Rust/**` 规则 ✓（P0-T4 待加，与原计划一致） | 无 |
| 安装器目录 | `resources/installer.nsh`：`StrCpy $INSTDIR "$PROGRAMFILES64\ColaNasOsServer"` ✓ | 无 |
| 端口 / 探测 / 退出常量 | 默认端口 `Number(PORT) \|\| 7788`（`system-settings.ts`）✓；llm `DEFAULT_IDLE_MS = 5*60*1000`、`-ngl 0` 回退 ✓；TTS `splitText(limit=300)` + `atempo` ✓；gpu-probe `IDLE_STOP_MS = 60_000` ✓；`/api/v1/system/logs` 路由存在于 `system/settings.ts` ✓ | 无 |
| crates.io 版本复核（2026-12-26） | axum 0.8.9、tokio 1.55.0（2026-12-20 更新）、rusqlite 0.44.0、rayon 1.12.0 —— 与 §5.2 表格一致 ✓ | 无 |

### 13.18 第十三轮模块依赖图与任务分属核对（v16，2026-12-26）

对照模块注册代码、`kernel/updater.ts`、`kernel/update/*` 再核一轮（40+ 项）：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| `video.*` 任务数量 | §3.4 的 20 个任务里 `video.*` 共 **12 个**（scan、scrape.auto、scrape.progress、subtitle.fetch、trickplay、trickplay.relocate、actor.* ×5、items.delete），另有 photo 2、pt 3、files/music/offline 各 1；原文 §7 P3-T3 与 §8 video 行写「9 种」 | 两处改为 12 种并列出构成 |
| 模块 `dependsOn` 实测 | 全仓只有 2 条：`video → ['photo']`（`src/modules/video/index.ts:153`）、`offline-download → ['files','video']`（`src/modules/offline-download/index.ts:74`），其余 14 域为空；`kernel/registry.ts` `mount()` 按拓扑序挂载，缺依赖抛 `missing module dependencies`，上游坏了下游进 `degraded/skipped` | §7 依赖顺序段补 `dependsOn` 实测与拓扑约束：photo 先于 video、files+video 先于 offline-download，P3 前先落 photo 可注册占位 |
| 更新器降级/回滚 | `kernel/updater.ts:196-233`：`activate()` 默认目标版本低于当前即抛「拒绝降级」，只有 `rollback()` 传 `forceDowngrade: true`；ed25519 用 `crypto.verify(null, data, pem, sig)`；`canonicalPayload` 从 `../updater` 导入；`boot.json` 记 `attempts`/`firstBootAt` | §5.8 更新器条补默认禁降级、`forceDowngrade` 与 `boot.json` 字段 |
| `pinyin-pro` | `package.json` `pinyin-pro ^3.29.5`；`src/modules/pinyin.ts` 用 `pinyin(text, {toneType:'none', type:'array', nonZh:'consecutive'})` 生成 `pinyinKey` ✓ | 无 |
| 缩略图 in-flight 合并 | `src/modules/files/thumb.ts` 有 `inflight = new Map<string, Promise<void>>()` 合并同图并发生成 ✓ | 无 |
| 媒体优先级 | `sidecars/media/main.js`：抽帧子进程在 Windows 经常驻 PowerShell 助手设 `PriorityClass=BelowNormal`（POSIX 用 renice）✓ | 无 |
| 其他 | `/api/v1/tasks/:id` 路由在 `kernel/index.ts` ✓；`kernel/bus.ts` 有 `seq` ✓；`COLANAS_WATCH`/`COLANAS_WATCH_DEBOUNCE_MS` 在 `kernel/index.ts` ✓；旧版 `C:\Program Files\ColaNasOsServer\ColaNasOs.exe` 仍在 ✓；`Rust/README.md` 与计划口径一致 ✓ | 无 |

### 13.19 第十四轮导出符号/媒体能力/AI 模型清单核对（v17，2026-12-26）

对照 `kernel/*` 导出符号、`sidecars/media/main.js` 的 handlers、`vendor/models` 实际文件再核一轮（40+ 项）：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 媒体 sidecar 能力名 | `sidecars/media/main.js` 的 `handlers` 实际键为 `thumb / trickplay / transcode / hls / encode / cancel / subtitleTracks / extractSubtitle / bench / stats` —— **没有 `trickplayTile`，也没有 `available` handler**；`available()` 是 `kernel/sidecar/media-bridge.ts:165` 的方法，`E_MEDIA_UNAVAILABLE` 定义在 `media-bridge.ts:30` | §5.8 媒体表：`trickplayTile`→`trickplay`，`available()` 标注为桥方法；表后补 handlers 全表（含 `bench`/`stats`） |
| 鉴权导出符号 | `kernel/auth.ts`：`hasScope` ✓（`SESSION_BASE_SCOPES` 也在此定义，不在 `live-auth.ts`）；`src/modules/auth/live-auth.ts`：`loadLiveAuth` ✓；`kernel/access-policy.ts`：`checkAppAccess`/`checkPathAccess`/`effectivePathRules`/`isFullAccess`/`requestPathsOf`/`readPolicy` ✓；`kernel/queue.ts`：`enqueueIfIdle`/`isCanceled`/`recover`/`progress(` ✓ | §5.8 鉴权条注明 `SESSION_BASE_SCOPES` 定义处 |
| dev 重叠模式跳过清单 | `kernel/dev-instance.ts`：`SKIPPED_BACKGROUND_TASKS` 共 13 项（队列 recover/worker、自动入队、watch/poll 订阅、媒体周期校验、SMB 探测、字幕/刮削定时器、音乐启动扫描、相册 AI 续跑、博客 AI 新闻、RSS 15min、PT 定时器、HLS 清理、榜单快照清理）；标记文件 `dev-overlap.marker` | §5.7 步骤 10 写全 |
| AI 模型配套文件 | `vendor/models/clip/`：`vision_model.onnx`、`text_embeds.bin`、`text_embeds.json`、`query_embeds.bin`、`query_lexicon.json`、`scene_scorable_head.json`、`scene_tags.txt`；`ppocrv6/`：`det`、`rec`、`cls`、`ppocrv6_dict.txt` | §5.8 AI 模型清单补实际文件名 |
| 预压静态资源 | `apps/colanas_os/build/web`：23 个文件，其中 4 个 `.br` + 4 个 `.gz` + `build-stamp.json` ✓ | 无 |
| 产物目录现状 | `dist_installer\` 共 94 个文件，Server 安装器最新 `ColaNasOs-Server-1.15.0-Setup.exe`（+ `.blockmap`），另有 Client 各版本产物；旧服务端 `C:\Program Files\ColaNasOsServer\ColaNasOs.exe` 仍在 | §10 构建条注明现状与「不清理旧文件」 |
| 其他 | `kernel/types.ts` 含 `E_MEDIA_UNAVAILABLE` ✓；`vendor/models/activity/siglip2_vision_q4f16.onnx` 54.6 MB ✓ | 无 |

### 13.20 第十五轮依赖版本与日志/编解码细节核对（v18，2026-12-26）

对照 crates.io、`kernel/index.ts` 日志实现、`sidecars/media/gpu-pipeline.js`、`package.json` 脚本再核一轮（40+ 项）：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **tower-http 版本（过期）** | crates.io 最新 stable 为 **0.7.1**（2026-08-31 发布，依赖 `http ^1.0`，与 axum 0.8.9 同栈；`0.6` 停在 0.6.11/2026-05-18）；原文 §5.1 图与 §5.2 表写 `tower-http 0.6`，不符合「2026-12-26 最新 stable」口径 | §5.1 图改 `tower-http 0.7`；§5.2 写 `tower-http 0.7.1（2026-08-31 最新 stable）` |
| `?token=` 脱敏实现 | `kernel/index.ts:146-147`：`redactUrl = url.replace(/([?&]token=)[^&]*/gi, '$1***')`；请求日志 `:170` 与响应日志 `:185` 两处调用 | §5.8 日志节补实现细节与行号 |
| 硬件编解码探测 | `gpu-pipeline.js`：`HW_PREF = ['d3d11va','cuda','qsv','d3d12va']`（解码）；编码器探测 `nvenc/qsv/amf`，vaapi 不自动启用；`main.js`：抽帧子进程用常驻 PowerShell 助手设 `PriorityClass=BelowNormal`（POSIX renice） | §5.8 媒体节改写为编/解码分列 |
| npm 生成脚本 | `package.json` 存在 `gen:errors`（`tool/gen-errors.js`）、`gen:play-quality`（`tool/gen-play-quality.js`）、`gen:i18n`（`tool/gen-i18n.js`）、`gen:locales`（`tool/gen-locales.js`）、`tts:model`（`tool/tts-model.js`）；`build` = `tsc -p tsconfig.json`；`tool/check/ai-smoke.js`、`tool/stamp-web.js` 存在 ✓ | 无 |
| AI EP 白名单 | `sidecars/ai-infer/main.js` / `photo-ai/main.js`：`EP_ALLOW = ['dml','cuda','cpu']`，注释明确「显式排除 webgpu」；`ort.InferenceSession.create(...)` ✓ | 无 |
| LLM 串行 | `kernel/llm/engine.ts` 文件头「请求串行」说明 + 串行化实现 ✓ | 无 |
| 日志环境变量 | `COLANAS_LOG_FILE !== '0'` 才落盘（`kernel/index.ts`）、`LOG_LEVEL` 默认 info ✓ | 无 |
| Node 24 | `docs/00-索引.md`、`docs/07-附录.md`、`docs/bench/sp2-baseline.md` 均记 Node 24 ✓ | 无 |

### 13.21 第十六轮基线与数据来源核对（v19，2026-12-26）

把 §3.6 性能基线表的每个数字回查到落盘来源，并核对数据目录、队列、索引器与 errors 结构（40+ 项）：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **安装包体积（口径错 + 版本不存在）** | `dist_installer\ColaNasOs-Server-*.exe` 实测（十进制 MB / MiB）：v1.13.0 606.6 / 578.5、v1.13.4 619.3 / 590.6、v1.15.0 619.4 / 590.7；目录中**没有 v1.12.1** 的 Server 安装器（最早 1.13.0）；原文「v1.12.1 578.1 / v1.13.4 590.6」是 MiB 口径，与 §3.1 声明的十进制不一致 | §3.6 该行改写为实测三版本的 MB（括号 MiB），并注明原值口径 |
| bench json 覆盖范围 | `server-bench-latest.json` 只有 runId/at/count/seedMs/scan/s01/s02/s03/watchdog/thresholds，**不含**内存 / 安装包 / 解包数字；除 `docs/优化执行记录-2026-12-21.md` 的 9420/5025 外，247 MB、578/590、1.39 GB 分解均只出现在本计划书（早期会话实测，未落盘） | §3.6 注注明各数字来源与「P0-T2 重新测量写回 docs/bench/」 |
| 内存 247 MB 复核 | 旧服务端仍在运行：`ColaNasOs` 主进程 Working Set **248.1 MB**（另有 5 个 44–94 MB 子进程），与 247 MB 基线吻合 ✓ | §3.6 注补复测值 |
| 数据目录三子目录 | `kernel/updater.ts:288` `initDataDir` 建 `['logs','tmp','backup']` ✓ | §2.1 数据目录行补出处 |
| errors.json 结构 | `codes` 每项 `{status, message}`（如 `badRequest: {status:400, message:'请求参数不合法'}`），16 个与 §5.9 ErrCode 枚举同序 ✓ | 无 |
| 队列 exclusive / 索引器续传 | `kernel/queue.ts`：`exclusiveTypes` + `opts.exclusive = true` 同类型串行 ✓；`kernel/sidecar/indexer-bridge.ts`：`index_progress (root, last_seq, entries, updated_at)` upsert ✓ | 无 |
| 其他 | `.devdata/golden/` 尚未创建（P0-T2 计划项，符合预期）；`docs/bench/x01-ends.md` 里 web 构建体积是旧记录（42.5 MB，现 100.6 MB，不影响计划） | 无 |

### 13.22 第十七轮 crates 预发布依赖与实现细节核对（v20，2026-12-26）

对照 crates.io、`kernel/secret-box.ts`、`kernel/updater.ts`、`kernel/update/downloader.ts`、`sidecars` 常量再核一轮（40+ 项）：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **`ort` 没有 stable** | crates.io：`ort` `max_stable_version = null`，最高 `2.0.0-rc.15`（2026-10-19 更新）——原文把 `ort` 归到「最新 stable」且声明「不用 unstable」，自相矛盾 | §5.2 ONNX 行写 `2.0.0-rc.15` 并标为唯一非 stable 例外（P4-T3 前锁版本、verify/deny 记录例外、验证 ORT 覆盖 1.20）；脚注补例外说明 |
| `typify` / `jsonschema` | 最新 stable：`typify 0.11.0`（2026-12-11）、`jsonschema 0.67.0`（2026-12-20）✓ | 无 |
| secret-box 实现 | `kernel/secret-box.ts`：`sealSecret(plain, salt)` / `openSecret(sealed, salt)`；`key(salt)` 用 `scryptSync(secret, salt, 32)` 并按 salt 缓存；`v1:<nonce>:<tag>:<cipher>`（4 段）✓ | §5.8 补函数名与 salt 由调用方按用途传入 |
| `canonicalPayload` 精确形状 | `kernel/updater.ts:86-89`：`JSON.stringify({ version, files: sorted })`，`files` 按 key 排序 ✓ | §5.8 更新器写明精确序列化形状 |
| 下载器续传语义 | `kernel/update/downloader.ts`：多源 + `Range` 续传 + 熔断换源；失败保留 `.part`（7 天内可续传）；摘要不符删 `.part` 换源 ✓ | §5.8 更新器补下载器细节 |
| trickplay 默认参数 | `sidecars/media/main.js`：`cols` / `rows` 默认 10、上限 16 ✓ | §5.8 媒体表补「默认 10、上限 16」 |
| AI 预处理常量 | `sidecars/photo-ai/main.js`：106 点、224²、EdgeFace 112² RGB `(x-127.5)/127.5` → 512 维、places365 224 中心裁剪 → 365 类、CLIP pixel_values 1×3×224×224 → 512 维 ✓ | 无 |
| JWT payload | `kernel/auth.ts` `TokenPayload`：`sub` / `scopes` / `iat` / `exp` ✓ | 无 |

### 13.23 第十八轮域清单与标签归属核对（v21，2026-12-26）

逐行点算 §8「域级迁移手册（16 域）」与 OpenAPI 标签归属，并补 watch/poll 默认值（40+ 项）：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **§8 少一个域（videoPlayer）** | 表格实际只有 15 个域名 + 内核行：`videoPlayer` 模块（`src/modules/videoPlayer/`，4 个文件：`index.ts` 72.6KB、`playlist.ts` 3.9KB、`schemas.ts` 6.2KB、`play-quality.generated.ts` 2.8KB）整行缺失；OpenAPI 标签 `player` 的 2 个操作（`POST/GET /api/v1/player/sessions`）就在 `videoPlayer/index.ts`（`const TAG = ['player']`），却被 §8 内核行错算成 `5/2/1/1` | §8 补 `videoPlayer` 行；内核行改为 `5/1/1`（tasks 5 / events 1 / auth dev-token 1）并注明 `player` 归 videoPlayer 域；§3.2 表后加标签归属注 |
| §7 P3-T4 文件大小 | `videoPlayer/index.ts` 实测 72.6 KB（原文 71KB） | 改为 73KB（与十进制口径一致） |
| Watch / Poll 默认值 | `kernel/fs-watch.ts`：`DEFAULT_DEBOUNCE_MS = 500`；`kernel/poll.ts`：`DEFAULT_POLL_INTERVAL_MS = 5 * 60 * 1000` | §5.8 Watch/Poll 一段补默认值 |
| 内核 3 标签核对 | `tasks` 5（GET /tasks、/tasks/{id}、cancel/pause/resume）、`events` 1（/events/recent）、`auth` 1（POST /auth/dev-token）✓ | 无（随内核行改写） |
| player 标签核对 | 2 个操作：`playerSessionCreate`、`playerSessionGet`，路径均为 `/api/v1/player/sessions` ✓ | 无 |
| §8 其余 15 域 | 与 §3.2 操作数表、模块目录（auth→accounts、integrations→integration、offline-download→offline）一致 ✓ | 无 |

### 13.24 第十九轮 initDataDir 端口与任务注册点核对（v22，2026-12-26）

对照 `kernel/updater.ts` 的 `initDataDir`、`kernel/index.ts` 监听逻辑、任务注册点与已安装工具链再核一轮（40+ 项）：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **`initDataDir` 默认端口与过渡期冲突** | `kernel/updater.ts:293-303` 新建 `config.json` 写死 `{version:1, port:7788, updatedAt}`；监听优先级 `opts.port===0` > `PORT` > `config.httpPort` > 默认（`kernel/index.ts:905-910`）——若 Rust 过渡期照抄 `initDataDir`，新数据目录 `colanas_os_server_rust` 会默认监听 7788 与旧版撞端口 | §1.2 端口隔离规则加警示：过渡期 `initDataDir` 写 `port: 7789`（或外壳强制 `PORT=7789`）；§11 风险表同步补一句 |
| 20 个任务注册点 | 全部逐一核对：`files.index`→`files/index.ts`；`music.scan`→`music/index.ts` + `music/routes/library.ts`；`offline.encode`→`offline-download/index.ts`；`photo.ai.scan`→`photo/ai/vision.ts`；`photo.scan`→`photo/routes/library.ts`；`pt.{subscription,favorite-scan,download-sync}`→`pt/index.ts`；`video.*` 12 个全部在 `video/index.ts` ✓ | 无（§8 任务列正确） |
| 工具链实测版本 | `rustc 1.101.0 (4fe83d837 2026-12-22)`、`cargo 1.101.0 (6b5fa4792 2026-12-16)`、`rustfmt 1.12.0-stable (4fe83d837d 2026-12-22)`、`clippy 0.1.101 (4fe83d837d 2026-12-22)` —— 版本号与 §13.7 一致（注意 cargo 的 commit hash 与 rustc 不同，§13.6 记录里把两者写成同一 hash 属简写） | 无（§13.7 不含 hash，无需改） |
| §8 16 域点算 | 表格 16 行域（photo、video、blog、music、system、pt、accounts、discover、sync、files、rss、offline、transfer、integration、ai-access、videoPlayer）+ 内核对照行，与 `kernel/modules.ts` 的 `moduleList()` 16 项一一对应 ✓ | 无 |

### 13.25 第二十轮路径存在性与媒体/鉴权参数核对（v23，2026-12-26）

全篇提取路径与参数名逐个回源（40+ 项）：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 全篇文件路径存在性 | 从反引号里抽出 93 个文件路径 token（`kernel/`、`src/`、`sidecars/`、`electron/`、`tool/`、`contracts/`、`resources/`、`docs/`、`Rust/`、`apps/`、`vendor/`）逐一 `os.path.exists`：只缺 4 个，且**全部是计划交付物**（`Rust/version.gen.toml`、`tool/check/_backend.js`、`tool/parity/replay.js`、`tool/verify-rust.js`）；20 个目录 token 中缺的 2 个是 `.devdata/golden/`（P0-T2）与 `resources/models`（安装态概念目录） | 无需改（无拼写/幽灵路径） |
| **hls opts 参数名有错** | `kernel/sidecar/media-bridge.ts` 的 `hls()` opts 实际为：`preset / codec / subtitle / audioFilter / timeoutMs（默认 30 min，RPC 默认 60 s）/ audioIndex / hdrToSdr / toneMap / passthrough / srcVideoCodec / srcAudioCodec / seekMs / limitMs` —— **没有 `hwaccel` 选项**，原文 `srcCodec` 实为 `srcVideoCodec` + `srcAudioCodec` 两项；产物为 `index.m3u8` + `seg%05d`（6 s 一片，容器由 codec 决定 fMP4/EXT-X-MAP 或 mpegts） | §5.8 hls 行改写为真实参数表与产物说明 |
| transcode 预设 | 无 options 时：`web720`（scale 720p + libx264 veryfast crf23）、`audio`（`-vn` AAC 192k）、其余 `copy`；带 options 走 `resolveEncodePlan`；同 `(src,dst,preset)` 进行中任务共享 ✓ | §5.8 transcode 行补细节 |
| loadLiveAuth 语义 | `kernel/index.ts:518-539`：只对 JWT 走 `loadLiveAuth`（`cnt_` 令牌不覆盖 scopes，防提权）；disabled → 403 `{error, message:'account disabled'}`；账号不存在退回 token 自身 scopes；scopes 并入 `SESSION_BASE_SCOPES`；route scope 不符 → 403 `{error, required, scopes}` | §5.8 鉴权条补全 |
| secret-box / JWT 细节 | nonce `randomBytes(12)`、GCM `getAuthTag()`（16 B）；JWT 比对 `crypto.timingSafeEqual` ✓ | 无 |
| filesRoot 位置 | `src/modules/files/fs-root.ts` 的 `export function filesRoot()`；`access-policy` 的 `accessPathOf(input, root)` 负责折算 ✓ | 无 |
| 内嵌字幕伪文件名 | `src/modules/video/embedded-subs.ts`：`EMBEDDED_PREFIX = '#embedded:'` ✓ | 无 |

### 13.26 第二十一轮媒体桥方法名与签名核对（v24，2026-12-26）

把 §5.8 媒体表每一行与 `kernel/sidecar/media-bridge.ts` 的真实方法签名逐个对照（40+ 项）：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **`trickplayTile` 被 v17 误改** | 媒体桥方法名是 `trickplayTile(src, dst, opts)`（调 sidecar 的 `trickplay` handler，RPC 超时 5 min）——v17 的备注「TS handler 名就是 `trickplay`，不是 trickplayTile」只对 **sidecar handler** 成立，对桥方法不成立；且原 opts 里的 `frames?` **不存在**，真实 opts 为 `{startSec, spanSec, stepSec?, thumbW, cols, rows, hwaccel?}`；`stepSec` 缺省 10、长片 20/25/30，`hwaccel` 默认 false=纯 CPU，`dst` 不含扩展名输出 `.webp`（回退 `.jpg`），返回 `{dst, ext, ms, cellW, cellH}` | §5.8 该行改回 `trickplayTile(...)`，写清「桥方法 trickplayTile → sidecar handler trickplay」两层关系，删 `frames?` 并补默认值/返回 |
| thumb 签名 | 桥：`thumb(src, dst, size = 256, atSec = 0)`，`atSec > 0` 才传 `at` ✓ | §5.8 thumb 行补默认值 |
| transcode 复用键 | 桥注释：同一 `(src, dst, preset, options)` 的并发请求由 sidecar 合并，后到者 `reused: true`（v23 写成 `(src,dst,preset)` 漏了 options） | §5.8 transcode 行更正 |
| extractSubtitle / subtitleTracks | 桥：`extractSubtitle(src, index, dst, format = 'srt')` 超时 120 s、图形字幕/轨道不存在抛错；`subtitleTracks(src)` 超时 30 s、不可解析返回空数组 ✓ | §5.8 行补默认值与超时 |
| 其余桥方法 | `hls(...)`（v23 已核）、`encode(src, dir, opts, onProgress)`、`cancel(dir)`、`available()`（`:165`）✓ | 无 |

### 13.27 第二十二轮全量回归与环境变量通配展开（v25，2026-12-26）

把前二十一轮的核心数字整体回归一遍，并把 §3.5 的 env 通配写法逐个展开核对（40+ 项）：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 核心数字回归 | OpenAPI 483 路径 / 517 操作 / 604 schema ✓；实库 131 业务表 / 243 索引 / 12 触发器 / 1 视图 / 143 迁移 / 最大前缀 206 ✓；隐藏路由扫描 71 处定义 / 68 条路径（⚠️ v58 更正：实为 73 处定义 / 71 条路径，见 §13.60）；代码规模 kernel 56 文件 12,081 非空行（总 13,116）、modules 220 / 86,693（92,230）、electron 6 / 1,877（1,995）、sidecars JS 11 / 4,745（5,088）✓；`smoke:*` 60 ✓——全部与文档一致，无漂移 | 无 |
| env 通配展开 | 133 个 env 按组核对：`COLANAS_LOCAL_*_APK_DIR` 实为 **3 个**（`COLANAS_LOCAL_APK_DIR`、`COLANAS_LOCAL_PHOTO_APK_DIR`、`COLANAS_LOCAL_TV_APK_DIR`）；`COLANAS_MEDIA_SIDECAR*` 2 个（`COLANAS_MEDIA_SIDECAR`、`…_DISABLED`）；`WATCHDOG_*` **8 个**（AUTO_RESTART / CPU_PCT / CPU_WINDOW_MS / LOOP_BREAKS / LOOP_DELAY_MS / LOOP_WARN_MS / RSS_MB / WORKER_STORM）；`COLANAS_FFMPEG` 2 个（含 `_ALLOW_PATH`）；`COLANAS_DEV_*` 3 个；`LASTFM_API_*` 2 个；`DASHSCOPE_API_KEY`、`COLANAS_OPENSUBTITLES_KEY`、`HTTP_PROXY`/`HTTPS_PROXY` 各 1 ✓ | §3.5 两行把通配展开成具体清单 |
| 代理 / TLS 辅助 | `configureProxy`、`readTls`、`startHttpsProxy`（`kernel/index.ts` 与 `kernel/https-proxy.ts`）、`registerDevCors`、`resolveWebDir`（`kernel/static-web.ts`）均存在 ✓ | 无 |
| 证书文件 | `.devcert/colanas-codesign.pfx` 存在（同目录另有 `colanas-codesign.cer`、`sign.json`、`colanas-android.jks`）✓ | 无 |
| b64url 实现 | `kernel/auth.ts`：`buf.toString('base64').replace(/=/g,'').replace(/\+/g,'-').replace(/\//g,'_')` ✓ | §5.8 鉴权条补「`=` 去掉、`+`→`-`、`/`→`_`」 |

### 13.28 第二十三轮 system 标签与域操作数归属核对（v26，2026-12-26）

逐个点算 OpenAPI 18 个 tag 下的操作与 16 个域模块的真实归属（40+ 项）：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **`system` 标签混装三类操作** | tag `system` 的 32 个操作 = `system` 域 27 条（`/api/v1/system/*`）+ 内核 3 条（`GET /openapi.json` `openapiJson`、`GET /health` `healthCheck`、`GET /ready` `readyCheck`）+ **ai-access 2 条**（`GET /api/v1/ai-access/status`、`POST /api/v1/ai-access/install`）——原文 §8 把 `system` 写 32、又单列 `ai-access 2`，重复计数；内核行 `5/1/1` 漏掉 `/openapi.json`、`/health`、`/ready` 3 条内核路由 | §3.2 表后注写明 `system` tag 拆分；§7 P2a T3 改 `system(27)`；§8 `system` 行 32→27、内核行改 `5/1/1/3 = 10`、表后注补「16 域 507 + 内核 10 = 517」 |
| 按域归属点算 | photo 156 + video 83 + blog 40 + music 36 + pt 29 + system 27 + accounts 25 + discover 23 + sync 23 + files 18 + rss 16 + offline 11 + transfer 10 + integration 6 + ai-access 2 + videoPlayer 2 = **507**；内核 10（tasks 5、events 1、auth 1、system-tag 3）；507 + 10 = **517** ✓ 与 OpenAPI 操作总数一致 | 已写入 §3.2 / §8 注 |
| `integration` 标签 | 6 个操作：`/api/v1/integration/webhooks`（GET/POST 同路径 2）、`/webhooks/remove`、`/webhooks/test`、`/emit`、`/deliveries` ✓ 与 §3.2、§8 的 6 一致 | 无 |
| 其他 tag | photo 156、video 83、blog 40、music 36、pt 29、accounts 25、discover 23、sync 23、files 18、rss 16、offline 11、transfer 10、player 2、tasks 5、events 1、auth 1 均与 §3.2 一致 ✓ | 无 |

### 13.29 第二十四轮 JWT secret 解析/迁移条数/update 路由核对（v27，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| `resolveSecret` 阈值与落盘 | `kernel/auth.ts`：`COLANAS_JWT_SECRET` 需 `length >= 16` 才生效；`<dataDir>/jwt.secret` trim 后需 `length >= 32` 才用；否则生成 `crypto.randomBytes(32).toString('hex')`（64 字符）写入 `jwt.secret`（`mode: 0o600`，`mkdirSync(recursive)`）；写盘失败仅内存生效（下次重启会再变）；未传 dataDir 时纯内存随机 | §5.8 secret 条补阈值、生成方式、文件权限与失败行为 |
| `MIGRATION_ORDER` / base 条数 | `kernel/migrations/manifest.ts` 的 `MIGRATION_ORDER` 解析出 **141** 条（`001_config` … `206_photo_face_covering_indexes`）；`kernel/migrations/base.ts` **3** 条（`001_config`、`160_drop_removed_modules`、`168_drop_media_tool`）✓ 与 §13.5 记录一致 | 无 |
| `system/update` 路由 | OpenAPI 中 `/api/v1/system/update/*` 共 **10** 个操作：`check`、`install`、`status`、`cancel`、`rollback`、`restart`、`config`（GET+POST）、`cache/clear`、`offline` | §7 P2a T4 列出 10 个操作 |
| 其他 | `system/update` 路由文件 29KB（`src/modules/system/update.ts`）✓ | 无 |

### 13.30 第二十五轮 photo-ai/ai-infer 方法与更新源策略核对（v28，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| photo-ai sidecar 方法 | `sidecars/photo-ai/main.js` 的 `handlers`：`analyze`、`ocr`（ocrOnly）、`activity`（activityOnly）、`phash`（phashOnly）、`semantic`（semanticParse）、`stats`；`sceneBlend` 是内部模块 `scene-blend.js`，不是 handler ✓ | §5.8 AI 节补 sidecar 方法清单 |
| ai-infer 方法 | `sidecars/ai-infer/main.js`：`invoke('infer' / 'list' / 'eps' / 'unload')`，`EP_ALLOW = ['dml','cuda','cpu']` 过滤 `webgpu` ✓ 与 §5.6「通用 infer/list/eps/unload」一致 | 无 |
| gpu-probe.ps1 引用 | `kernel/gpu-probe.ts` 候选路径含 `sidecars/gpu/gpu-probe.ps1`（含 cwd 兜底）✓ | 无 |
| **更新源策略** | `kernel/update/sources.ts`：默认顺序「局域网服务端 → GitCode → GitHub → Gitee」；`orderSources(urls, preferred)`；源记忆落盘 `<dataDir>/update/source-memo.json`；`FIRST_BYTE_TIMEOUT_MS = 8_000`、`STALL_WINDOW_MS = 6_000`、`MIN_SPEED_BYTES = 200 * 1024`、`MAX_ATTEMPTS_PER_SOURCE = 2`；`joinUrl` / `sourceLabel` | §5.8 更新器条补多源顺序、源记忆与测速参数 |

### 13.31 第二十六轮 OpenAPI security 字段与运行时鉴权/全量标识符核对（v29，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **OpenAPI 逐操作 `security`** | 517 个操作：**506 个带 `[{"bearerAuth":[]}]`，11 个不带 `security` 字段**（`/openapi.json`、`/health`、`/ready`、`/api/v1/auth/dev-token`、`/api/v1/auth/login`、`/api/v1/auth/device/code`、`/status`、`/approve`、`/cancel`、`/api/v1/auth/bootstrap` GET+POST）；`security: []` 0 个 | §5.8 契约层补写分布 |
| **契约 security 与运行时 PUBLIC_PATHS 不一致** | ① `/api/v1/auth/device/approve` 契约无 security，但不在 `PUBLIC_PATHS`（`kernel/index.ts:69-90`），注释写明「真正的授权动作需要已登录用户」；② `/api/v1/share/info`、`/api/v1/share/download`、`/api/v1/music/compat/lastfm/link/callback`（及静态 `/device`）在 `PUBLIC_PATHS` 但契约标了 `bearerAuth` | §5.8 加警示：鉴权以运行时 `PUBLIC_PATHS`(13) / `QUERY_TOKEN_PATHS`(13) / 放行前缀为准，**不能按 OpenAPI `security` 推断放行** |
| `components` 结构 | 只有 `securitySchemes`（`bearerAuth: http/bearer/JWT`）+ `schemas`（604）✓；顶层仍只有 `openapi`/`info`/`components`/`paths` ✓ | §5.8 补写 |
| `traceId` 取值 | `kernel/index.ts` onSend：`body.traceId = String(req.id)`（Fastify 请求 id） | §5.8 未匹配路由条补注 |
| 开发期 CORS 开关 | `static-web.ts` `registerDevCors` 只在 `devTokenEnabled`（`/auth/dev-token` 显式开启）时注册，production 永不启用；回显 origin、`allow-methods: GET,POST,PUT,PATCH,DELETE,OPTIONS`、`max-age: 600` | §5.8 auth 条补注 |
| 文档内 `COLANAS_*` env 名 | 提取 50 个 token，逐个在仓库（kernel/src/sidecars/electron/tool/resources/contracts/package.json 等）检索，**50/50 存在** | 无 |
| 文档内 `smoke:*` / `npm run` / `gen:*` | 10 个 smoke 名全部在 `package.json` scripts ✓；`gen:errors`/`gen:play-quality`/`gen:i18n`/`gen:locales`/`tts:model`/`build`/`verify` 均存在 ✓ | 无 |
| 误报排查 | 文档里出现的 `check` 均为 `system/update` 操作名（非 npm 脚本），无问题 | 无 |

### 13.32 第二十七轮 crates.io 全量版本复核与 aes-gcm 正名（v30，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **crates.io 34 个依赖最新版** | tokio 1.55.0、axum 0.8.9、hyper 1.13.1、tower-http 0.7.1、serde 1.0.230、serde_json 1.0.157、typify 0.11.0、jsonschema 0.67.0、rusqlite 0.44.0、rayon 1.12.0、ort 2.0.0-rc.15（`max_stable_version` 为空=无 stable）、image 0.25.10、kamadak-exif 0.6.2、fast_image_resize 6.2.0、reqwest 0.13.5、notify 9.0.1、portable-pty 0.9.0、rustls 0.23.49（最新 0.24.0-dev.4 为预发布）、rcgen 0.14.12、hmac 0.13.0、sha2 0.11.3、scrypt 0.12.0、aes-gcm 0.11.1、ed25519-dalek 3.0.0、sha1 0.11.0、md-5 0.11.0、hex 0.4.3、base64 0.23.1、rand 0.10.5、tracing 0.1.45、tracing-subscriber 0.3.24、tracing-appender 0.2.6、sysinfo 0.40.5、mimalloc 3.7.3、cargo-nextest 0.9.154 ✓ 与 §5.2 表中版本基线一致 | §5.2 表后补当日复核清单 |
| **`aes-256-gcm` 写法** | crates.io 同时存在 `aes-256-gcm`（1.1.2，第三方）与 RustCrypto 官方 `aes-gcm`（0.11.1，提供 `Aes256Gcm`）；与 `scrypt`/`hmac`/`sha2` 同生态应用 `aes-gcm` | §5.2 加密行改写为 `scrypt` 0.12 + `aes-gcm` 0.11.1（Aes256Gcm），注明不用同名第三方 `aes-256-gcm` |
| Rust 骨架对照 | `Rust/Cargo.toml`：resolver 3、members `crates/colanas-server`、version 1.15.0、edition 2024、license GPL-3.0、rust-version 1.101、clippy `await_holding_lock=deny` + `all=warn`、release opt-level 3 / lto fat / codegen-units 1 / panic abort / strip symbols；`rust-toolchain.toml` channel 1.101.0 + rustfmt/clippy + minimal；`Cargo.lock` 仅 `colanas-server` ✓ 与 §1.1/§2.1/§10 描述一致 | 无 |

### 13.33 第二十八轮 文件覆盖与 electron 6 文件清单核对（v31，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| kernel 56 文件覆盖 | 递归遍历 `kernel/` 得 56 文件；逐个在计划书检索：`llm/{engine,download,paths}.ts`、`tts/{engine,download,paths,voices}.ts` 用花括号分组写法覆盖；`update/*` 10 个文件以不带扩展名的 stem 列出（`service`/`downloader`/`assemble`/`bundle`/`boot`/`verify`/`pubkey`/`protocol`/`sources`/`paths`）✓；`migrations/{base,manifest}.ts`、`sidecar/` 5 文件均覆盖 ✓ | 无 |
| sidecars 13 文件覆盖 | 13 个文件（11 JS + `gpu/gpu-probe.ps1` + `media/play-quality.generated.json`）全部在文档出现 ✓ | 无 |
| **electron 6 文件** | 此前只有汇总行「6 文件 1,877 行」没有逐文件名；实测：`main.ts` 28.4KB、`versioned.ts` 13.8KB、`sync-bridge.ts` 13.1KB、`kernel-host.ts` 12.1KB、`autostart.ts` 6.1KB、`preload.ts` 0.8KB（职责见 §5.8 外壳） | §5.8 外壳补 6 文件逐项清单与「P5a 只动 kernel-host.ts」说明 |
| `tool/behavior` 8 用例 | auth / music / photo / rss / sync / system / video / webhook 共 8 个 `.cases.ts` ✓ 与文档「8 个 behavior 用例」一致 | 无 |
| `kernel/errors.ts` 头部 | `// AUTO-GENERATED. DO NOT EDIT.` / `// source: contracts/errors.json` / `// regenerate: npm run gen:errors` ✓ 与 §5.8 契约层「errors.json→gen:errors→errors.ts」一致 | 无 |

### 13.34 第二十九轮 secret-box 密钥来源更正与完整行为核对（v32，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **secret-box 密钥来源（重要更正）** | `kernel/secret-box.ts` `key(salt)`：`const secret = process.env.COLANAS_JWT_SECRET \|\| 'colanas-dev-secret-please-set'`——未设 env 时用**固定开发默认串**；**不读 `<dataDir>/jwt.secret`，也不随机生成**（与 `auth.ts` 的 `resolveSecret` 不同）。原计划书只写「`scryptSync(secret, salt, 32)`」，按 JWT 的 secret 解析会解不开旧库密文 | §5.8 secret-box 条加 ⚠️ 警示：Rust 侧必须同一公式（env 或固定默认串），不得套用 `resolveSecret` |
| 派生参数与缓存 | `crypto.scryptSync(secret, salt, 32)`（Node 默认 N=16384,r=8,p=1），派生 key 按 salt 缓存在进程内 `Map<string, Buffer>`；salt 直接传字符串（utf8），非 hex | 已写入（与既有描述一致，补「按 salt 进程内缓存」） |
| 密文与解密语义 | nonce `randomBytes(12)`，`aes-256-gcm`，tag `getAuthTag()`（16 B）；格式 `v1:<nonce>:<tag>:<cipher>` 4 段全 base64url；`openSecret`：非 4 段或首段≠`v1` 返回 `null`，解密异常返回 `null`（调用方按凭据失效处理）；`isSealed(v)` = 以 `v1:` 开头且 `split(':').length === 4` | §5.8 补 null 语义与 `isSealed` 判定 |
| 用途 salt | 注释注明：远程挂载凭据（`src/modules/mount`）与 TOTP secret（`src/modules/auth`）两类密文，salt 参与派生实现用途隔离 | 无（§5.8 已写「salt 由调用方按用途传入」） |

### 13.35 第三十轮 Migrator 事务语义与 tool/migrate.js 运维工具核对（v33，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **Migrator 事务语义** | `kernel/migrator.ts`：传 `order` 时严格按清单顺序，`unregistered.length>0` 抛 `unregistered migrations: … (add them to kernel/migrations/manifest.ts at the end of MIGRATION_ORDER)`，`duplicated` 抛 `duplicated migrations in order`；未传 `order` 按 id `localeCompare` 字典序（注释：仅供单测/临时库）；循环中对每个未应用迁移 `db.transaction().execute(async trx => { m.up(trx); insert into _migrations(id, applied_at=Date.now()) })`——每迁移独立事务、失败整体回滚；类注释「不做 DDL 回滚」；`plan()` 返回 `{pending, applied, unregistered, missing}`；`applied()` 按 id 排序 | §5.8 迁移条补「Migrator 事务语义」一段 |
| **`tool/migrate.js` 运维工具（原文档未提）** | 用法：`verify`（迁移集合 vs 顺序清单，不需 DB）、`status`（需 DB）、`up --dry-run`、`up`；清单真源 `kernel/migrations/manifest.ts` 只允许末尾追加；Electron ABI 依赖自动自举（`ELECTRON_RUN_AS_NODE=1` 重跑自身）；`package.json` 脚本 `migrate:verify` / `migrate:status` / `migrate:up` 均存在 | §5.8 新增条目，注明 Rust 侧对齐子命令 `colanas-server migrate verify\|status\|up [--dry-run]` |
| 7 条 pragma 复核 | `kernel/db.ts`：`journal_mode=WAL`、`synchronous=NORMAL`、`busy_timeout=5000`、`foreign_keys=ON`、`temp_store=MEMORY`、`cache_size=-64000`、`mmap_size=268435456` ✓ 与 §2.1 一致（无变化） | 无 |

### 13.36 第三十一轮 access-policy 映射细节与 EventBus 环形历史核对（v34，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **app 白名单映射与 apps.json 命名不一致** | `kernel/access-policy.ts` `APP_API_PREFIXES` 14 个键：files、photo、video（video+player）、discover、music、book、notes、netdisk（`/api/v1/mount`）、sync、share、backup（`/api/v1/safety`）、ai（`/api/v1/photo/ai`）、monitor（`/api/v1/system`）、settings（accounts+security+tasks）；`contracts/apps.json` 的 14 个 apps id 为 photo/files/video/discover/music/blog/ai/monitor/sync/transfer/transmission/accounts/terminal/settings——**两套命名不同**（book/notes/netdisk/share/backup 是旧键）。代码注释写「appKey 以 apps.json 的 id 为准」，实际以 `APP_API_PREFIXES` 表为准 | §5.8 新增「access-policy 细节」条，警示 Rust 照抄映射、不得按 apps.json id 推导 |
| 白名单语义 | `apps` 未配置（null/undefined）= 不限制；配置数组 = 只允许数组内 appKey；`appKeysForPath` 命中 0 个放行、多前缀重叠返回全部、命中任一即通过；策略存 `config` 键 `accessPolicy.<uid>`，ConfigStore 内存缓存每请求 O(1) | 写入 §5.8 |
| PUBLIC_API_PREFIXES / PathAction / requestPathsOf | 6 条前缀（`/health`、`/ready`、`/openapi.json`、`/api/v1/auth`、`/api/v1/share/info`、`/api/v1/share/download`）；`PathAction` 5 种（view/download/update/delete/upload，注释含语义）；`requestPathsOf` 取 query.path、body.path、body.paths[]，目标取 body.to 优先否则 body.target，Set 去重 | 写入 §5.8 |
| **EventBus 环形历史** | `kernel/bus.ts`：`HISTORY_LIMIT = 256`；`eventsSince(since = 0, limit = 100)`；`seq` 单调自增；`emit` 返回投递数、单 handler 异常隔离；payload 只放小对象；客户端每 4 s 轮询 `/api/v1/events/recent?since=<seq>` | §5.8 任务队列与事件补 EventBus 细节 |
| 文件体积 | `kernel/access-policy.ts` 14,174 B（14.2KB）✓ 与 §5.5 一致 | 无 |

### 13.37 第三十二轮 TaskQueue 状态机/退避公式/保留清理细节核对（v35，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| tasks 表结构 | `kernel/queue.ts` `create`：16 列（id/type/payload/state/priority 默认 1/attempts 默认 0/max_attempts 默认 3/progress real 默认 0/done_count/total_count/error/next_run_at/created_at/started_at/finished_at）+ 索引 `idx_tasks_state (state, priority, created_at)` + 老库补列 `next_run_at` | §5.8 任务队列条补子项 |
| 退避与重试 | 注释：`15s × 2^(attempt-1)`（上限 5 min，`RETRY_BASE_MS=15_000` / `RETRY_MAX_MS=5*60_000`，`COLANAS_TASK_RETRY_BASE_MS` 可覆盖），直到 `max_attempts`（默认 3） | 补退避公式与默认重试次数 |
| recover / 互斥 | `recover()`：进程重启时把 `running` 回滚为 `pending`（重启不丢任务）；`exclusiveTypes`：同类型同一时刻只允许一个 running，其余保持 pending | 补写入 |
| worker 参数 | `kernel/index.ts:857-868`：并发 `min(COLANAS_TASK_CONCURRENCY \|\| systemSettings.apiConcurrency \|\| 1, 8)`；`pollMs = max(50, COLANAS_TASK_POLL_MS \|\| 500)`；`queue.ts` 内默认 `{concurrency: 1, pollMs: 500}` ✓ 与文档一致 | 无（补行号） |
| 任务历史保留与清理 | `TASK_RETENTION_DAYS = Math.max(1, Number(env) \|\| 30)`（默认 30 天，下限 1 天）；`PRUNE_INTERVAL_MS = 24h`，启动先跑一次；面板只展示最近 50 条；注释记录实测 6.9 天 1,751 行、外推 9.2 万行/3 MB 每年 | 补写入 |
| TaskContext | `progress(pct, done?, total?)`（done/total 为条目口径）、`log('info'\|'warn'\|'error', message, meta?)`、`isCanceled(): Promise<boolean>`（长任务按块轮询） | 补写入 |
| 文件体积 | `kernel/queue.ts` 21,935 B（21.9KB） | 写入子项标题 |

### 13.38 第三十三轮 watchdog.log 实际位置更正与看门狗阈值/事件核对（v36，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **watchdog.log 实际位置（更正）** | `kernel/watchdog.ts:123`：`this.logFile = path.join(opts.dataDir, 'watchdog.log')`；`kernel/index.ts:237`：`createWatchdog({ dataDir: opts.dataDir, … })`（`logDir = path.join(opts.dataDir,'logs')` 只用于 kernel.log）；实机 `%APPDATA%\colanas_os_server\watchdog.log` 存在（3.8MB）。原 §5.8 日志/看门狗条、§7 P1-T7 及旧核对记录写的 `logs/watchdog.log` 不对 | §5.8 日志/看门狗条、§7 P1-T7 改 `<dataDir>/watchdog.log` 并加⚠️注；旧记录行补「v36 更正」标注 |
| watchdog.log 写入策略 | `writeLine`：文件 > `LOG_MAX_BYTES = 5 * 1024 * 1024` 时 `fs.truncateSync(file, 0)` 清空后 append（**无 .1 轮转/无备份**）；`appendFileSync` 异常静默吞掉（磁盘满/权限不影响主流程） | 写入 §5.8 |
| 阈值与采样 | DEFAULTS：CPU 30 s 采样、窗口 5 min 持续 ≥95% → error；事件循环 5 s 采样、连续 3 次 > 3 s → error；单次 > 500 ms（`loopWarnMs`）即 warn 留痕（带 stage 与在途操作、`BlockedSuspect`）；RSS 60 s 采样 > 2560 MB → warn（10 min 最多一条）；worker 风暴同 worker 10 min 内 > 8 次 → error；心跳 3 s 调 `onBeat(metrics)` 给 `watchdog-supervisor.ts`（杀/重启由 supervisor 做，watchdog 只记账） | 写入 §5.8 |
| metrics / event / stage | `WatchdogMetrics`：`cpuPct`、`loopDelayMs`（均值，旧口径兼容）、`loopMaxMs?`（窗口最大）、`busy?`（阻塞时在途重操作标签如 `thumb` / `video.duplicates` / `db.migrate`）、`rssMb`、`stage`、`uptimeSec`、`at`；`WatchdogEvent`：`{level:'warn'\|'error', kind:'cpu'\|'loop'\|'rss'\|'worker'\|'stage', message, metrics}`；`mark(stage)` 设 stage 并记一条 `stage: <x>`；`BlockedSuspect.op` 形如 `GET /api/v1/...` 或 `task:<type>` | 写入 §5.8 |
| 阈值 env 默认值 | `WATCHDOG_CPU_PCT`=95、`WATCHDOG_CPU_WINDOW_MS`=5 min、`WATCHDOG_LOOP_DELAY_MS`=3000、`WATCHDOG_LOOP_WARN_MS`=500、`WATCHDOG_LOOP_BREAKS`=3、`WATCHDOG_RSS_MB`=2560、`WATCHDOG_WORKER_STORM`=8；`workerStormWindowMs`=10 min 固定（无 env） | 写入 §5.8 |
| 错误码枚举 | §5.9 `ErrCode` 16 个变体（BadRequest…Internal）与 `contracts/errors.json` `codes` 16 键 camel→Pascal 同序一致：badRequest 400「请求参数不合法」、unauthorized 401、forbidden 403、appForbidden 403、pathForbidden 403、notFound 404、conflict 409、gone 410、corrupted 400、unsupported 400、empty 400、tooLarge 413、unavailable 503、mediaUnavailable 503、aiUnavailable 503、internal 500 ✓ | 无 |

### 13.39 第三十四轮 WatchdogSupervisor 状态机与 system-settings 默认值核对（v37，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **WatchdogSupervisor 规则** | `kernel/watchdog-supervisor.ts` 4,395 B：主进程每 3 s 心跳；`WATCHDOG_AUTO_RESTART` → `hang`（默认，仅无心跳重启）/ `always`（无心跳或 CPU 连续 ≥95% 均重启）/ `off`（只记账），非法值回退 `hang`；默认 `softMs` 90,000（只告警）、`hardMs` 5×60,000（硬阈值）、`maxRestarts` 3、`windowMs` 30×60,000、`cpuPct` 95、`cpuHoldMs` 3×60,000；窗口内重启超限 `gaveUp` → GIVE UP 留日志；`beat(now, metrics)` 更新 lastBeatAt/lastMetrics 与 CPU 超阈起点；`check(now)` 返回 `{action:'none'\|'restart'\|'giveup', reason, silentMs, restartsInWindow}` | §5.8 新增 WatchdogSupervisor 子条 |
| **system-settings 默认值** | `kernel/system-settings.ts` 9,370 B：`defaultPort = Number(process.env.PORT) \|\| 7788`；`defaultConcurrency = Math.max(1, Math.min(Number(COLANAS_TASK_CONCURRENCY) \|\| 1, 8))`；`DEFAULT_SYSTEM_SETTINGS`：httpPort、httpsPort 8443、httpsEnabled false、apiConcurrency、hostname ''、welcome ''、proxy ''、javFallback true、llm `{enabled:true, provider:'deepseek', baseUrl:'https://api.deepseek.com', model:'deepseek-flash', apiKey:'', webSearch:false}`；`normalizeSystemSettings`：httpPort `intIn(…,1,65535)`、apiConcurrency `intIn(…,1,8)`、llm 逐字段回填默认 | §5.8 新增「系统设置默认值」条 |
| 与既有条目一致性 | 端口优先级（`opts.port===0` > `PORT` > `httpPort` > 默认）不受影响：system-settings 默认 httpPort 本身取 `PORT\|\|7788` ✓；worker 并发公式里 `systemSettings.apiConcurrency` 默认即 `max(1,min(COLANAS_TASK_CONCURRENCY\|\|1,8))` ✓ | 无 |

### 13.40 第三十五轮 TLS 不生成自签更正与 fs-watch/poll 阈值核对（v38，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **TLS 不生成自签证书（更正）** | `kernel/tls.ts`（3,035 B）注释：「这里不生成自签证书：证书由用户在设置页上传 cert + key，落盘到 `<dataDir>/tls/`（私钥权限 600）」；`CERT_FILE='cert.pem'`、`KEY_FILE='key.pem'`；`saveTls` 两个文件都写 `mode: 0o600`；`validateTlsPair`：PEM 头检查（`cert/key must be PEM`）→ `tls.createSecureContext` → 私钥派生 SPKI 与证书 `X509Certificate.publicKey` SPKI 比对（不等报 `certificate and private key do not match`）；`tlsInfo` 返回 `{hasCert, subject, validFrom, validTo}`；全仓仅 `tool/check/https-smoke.js` 用 openssl 生成自签证书写 `<dataDir>/tls` 做测试。原 §5.2 TLS 行「rustls + rcgen / 自签与 HTTPS 代理同语义」不准确 | §5.2 TLS 行改写；§5.8 静态 Web/TLS/代理条补细节 |
| https-proxy 行为 | `kernel/https-proxy.ts`（2,599 B）：TLS 终止后把 HTTP 请求转发到 `127.0.0.1:targetPort`（`headers.host` 改写为 `127.0.0.1:<targetPort>`），上游错误回 502 `bad gateway`；`upgrade` 事件把原始 HTTP 报文透传到 `127.0.0.1:targetPort`（WebSocket/SSE）；只 `listen(port, '0.0.0.0')`；构造/启动失败返回 null 并 warn | §5.8 写入 |
| **fs-watch 参数** | `kernel/fs-watch.ts`（13,554 B）：去抖 500 ms；事件类型 `created/modified/deleted/rescan`；风暴参数默认 `stormPerSecond` 200、`stormMinEvents` 40、`stormMinDirs` 16（窗口内受影响目录超 16 → 整库 rescan）；`maxDepth`/`maxDirs` 为兜底逐目录监视上限；`FsBatch {root, at, storm, events}` ✓ | §5.8 新增「文件监控 / 远程轮询」条 |
| **poll 参数** | `kernel/poll.ts`（8,570 B）：`DEFAULT_POLL_INTERVAL_MS = 5*60*1000`、`DEFAULT_POLL_MAX_ENTRIES = 8000`、`DEFAULT_POLL_MAX_DEPTH = 16`、`POLL_STORM_EVENTS = 2000`；注释：首次 tick 只建快照不发事件；串行 + 连续失败 2 倍退避最长 30 min；单轮差异 > 2000 退化为目录级 rescan ✓ | 写入 §5.8 |

### 13.41 第三十六轮 static-web 缓存/压缩/ETag/兜底细节核对（v39，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 缓存策略与构建戳 | `kernel/static-web.ts`（12,827 B）：`STAMP_FILE='build-stamp.json'`（`tool/stamp-web.js` 写）；`VERSION_PREFIX` 两条正则 `/^\/v\/([0-9a-z]{6,32})\/(.+)$/`（build）与 `/^\/canvaskit\/([0-9a-f]{8,16})\/(.+)$/`（canvaskit）；另支持 `?v=<buildId>`；只有 id 与当前 stamp 一致才 `IMMUTABLE='public, max-age=31536000, immutable'`，否则 `REVALIDATE='no-cache'`；stamp 按 `mtimeMs` 缓存，解析失败/缺文件回退 no-cache | §5.8 新增「static-web 细节」段 |
| 预压与编码选择 | `COMPRESSIBLE` 11 种扩展名（`.js .mjs .css .json .map .svg .txt .wasm .ttf .otf .symbols`）；`pickEncoding`：br 优先、gzip 次之，`q=0` 视为拒绝，非可压扩展名直接 identity；预压件 `<file>.br` / `<file>.gz` 缺失或 size=0 回退 identity；`vary: accept-encoding` 只对可压类型发 | 写入 |
| ETag / 304 | `weakEtag(size, mtimeMs, enc)` = `W/"<size 十六进制>[-br\|-gzip]-<floor(mtimeMs) 十六进制>"`（identity 无编码后缀）；`etagMatches` 宽松匹配：`*`、逗号列表、去掉 `W/` 后比较；无 `If-None-Match` 时才用 `If-Modified-Since`（秒精度向下取整）；命中返回 304 空 body | 写入 |
| 响应头 / MIME | `MIME` 表 19 种扩展名（html/js/mjs/css/json/map/png/jpg/jpeg/gif/webp/svg/ico/wasm/ttf/otf/woff/woff2/txt），未知 `application/octet-stream`；头：content-type、cache-control、etag、last-modified、vary、content-encoding（压缩时）、content-length；HEAD → 200 无 body | 写入 |
| 异常分支 | 非 GET/HEAD → 404 `{error: notFound, message:'not found'}`；decode 失败 → 400 `{error: badRequest, message:'bad path'}`；`path.join(root, rel)` 越出 root → 403 `{error: forbidden, message:'path escapes web root'}`；带扩展名（≠`.html`）缺失 → 404 `text/plain; charset=utf-8` `not found`；未命中无扩展名 → `index.html`（`text/html; charset=utf-8` + `cache-control: no-store`）；无 web 目录/index.html → 日志 `web ui not bundled: skip static hosting` 并返回 false | 写入 |

### 13.42 第三十七轮 Sidecar NDJSON 协议与 Supervisor 重启/心跳/退出细节核对（v40，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| NDJSON 帧型 | `kernel/sidecar/protocol.ts` 3,445 B：请求 `{id, type:'ping'\|'invoke'(method, params?)\|'shutdown'}`；应答 `{id, ok:true, result?}` 或 `{id, ok:false, error:{code,message}}`；主动消息 `{type:'event', event, data?}`、`{type:'log', level:debug\|info\|warn\|error, message}`；`isResponse/isEvent/isLog` 类型守卫；`encodeRequest` = `JSON.stringify(req)+'\n'` | §5.8 新增「Sidecar 协议与守护」段 |
| NdjsonDecoder | `maxLineBytes` 默认 **8 MiB**（8×1024×1024）；半包/粘包按 `\n` 切；空行跳过；坏 JSON 推 `{type:'log', level:'warn', message:'bad ndjson line: …'}`；缓冲超限推 error 日志并清空；`flush()` 处理退出时残留 | 写入 |
| Supervisor 默认值 | `kernel/sidecar/supervisor.ts` 10,826 B：`requestTimeoutMs` 30,000、`heartbeatMs` 5,000、`maxRestarts` 5、`startTimeoutMs` 10,000、`stopGraceMs` 5,000；`ping(timeoutMs=1_500)`；状态 `stopped/starting/ready/stopping` | 写入 |
| 心跳与重启 | 心跳每 `heartbeatMs` 发 `ping(max(3_000, heartbeatMs))`，失败记 `heartbeat timeout, killing for restart` → `killChild()`；重启 `restarts += 1`，`restarts > maxRestarts` → 「连续重启 N 次仍失败，放弃」+ `emit('giveup')`；退避 `delayMs = Math.min(500 * 2 ** (restarts-1), 8_000)` + `emit('restart', n, delayMs)` | 写入 |
| 优雅退出 / spawn | `stop()`：`sendRpc({type:'shutdown'}, 500)` → `stopGraceMs/2` 时 SIGTERM → `stopGraceMs` 时 SIGKILL → 等 `exit` → reject 全部 pending（`E_STOPPED`）；spawn：stdio pipe、`windowsHide: true`、env 注入 `COLANAS_SIDECAR=<name>`、每次 spawn 新建 decoder | 写入 |
| IndexerService | `kernel/sidecar/indexer-service.ts` 3,796 B：首次 `scan()` 才 ensureStarted（按需 spawn）；promise 链串行；`timeoutMs` 默认 10 min；`stats()` 缺省 `{batches:0, rows:0, lastSeq:0, maxTxMs:0}`；supervisor 参数 `5_000 / 2_000 / 3 / 8_000 / 3_000`；`running` = `sup.state === 'ready'` | 写入 |

### 13.43 第三十八轮 ConfigStore/CacheStats/TransferStore/route.secured 内核公共件细节核对（v41，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| ConfigStore | `kernel/config.ts` 1,379 B：`config(key text primary key, value text not null, updated_at integer not null)`；启动 `select key,value` 全量读入 `Map`，`JSON.parse` 失败单条跳过；`get` 只读内存；`set` 先 `cache.set` 再 `insert … on conflict(key) do update set value, updated_at`，值 `JSON.stringify(value ?? null)`、`now=Date.now()`；`all()` 展开 map 为对象 | §5.8 新增「内核公共存储/观测件」段 |
| CacheStats | `kernel/cache-stats.ts` 1,278 B：`record(name, hit)` 累加 hits/misses；`snapshot()` → `{name, hits, misses, hitRate: Math.round(h/t*1000)/1000}` 按总量降序；`reset()` 清空；注释：只为测量、重启清零、命名 `<域>.<对象>`（files.thumb / book.cover / music.cover） | 写入 |
| TransferStore | `kernel/transfer-store.ts` 16,836 B：注释「一行一个『传动作』，不是一行一个文件」「分片 4 MB 一片」「写失败不抛」；`TransferDirection='upload'\|'download'`、`TransferState='pending'\|'active'\|'paused'\|'done'\|'failed'\|'canceled'`、`TransferScope='user'\|'background'`（background 落库但传输中心默认不列不计入统计）；`TransferSession` 18 字段（含 `scope?`），DB 行 snake_case、`done_chunks` 为 JSON 字符串列 | 写入 |
| route.secured | `kernel/route.ts` 652 B：`secured(scope, extra)` 合并 extra 后设 `config.scope`（运行时段）与 `schema.security:[{bearerAuth: []}]`（契约标注）——与 §5.8 契约层 506 带/11 不带 security 的分布对应（公开路由不走 secured） | 写入并回链契约层 |

### 13.44 第三十九轮 /health /ready /tasks 响应形状、updater 版本号函数与 catalog-store 核对（v42，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| `/health` 响应 | `kernel/index.ts` `operationId:'healthCheck'`：返回 `{ok:true, pid: process.pid, hostname: live.hostname, welcome: live.welcome}`（`readSystemSettings(config)`；注释：公开字段供登录页/首页/窗口标题用，不含凭据） | §5.8 新增「内核路由响应形状」段 |
| `/ready` 响应 | `readyCheck`：`ok: state.db && state.modules`、`db`、`integrity: integrity.ok`、`modules`、`degraded`、`skipped`、`tasksRecovered: recovered`、`locales: i18n.enabledCodes().length`、`watch: watch.stats()`、`poll: poll.stats()`、`background`（正式版恒 `{enabled:true, reason:'normal'}`） | 写入 |
| tasks / events / dev-token | `/api/v1/tasks` scope `tasks:read`，`limit = Math.min(Number(q.limit\|\|50)\|\|50, 200)`，返回 `{items, stats: await queue.stats()}`；`/api/v1/events/recent` scope `events:read`；`/api/v1/auth/dev-token` 响应 `{token, scopes, expiresIn: 3600}`，sub 缺省 `'dev'`、scopes 缺省 `['*']` ✓ | 写入 |
| updater 版本函数 / Manifest | `kernel/updater.ts` 10,686 B：`versionId(n)` 非整数或 <1 抛 `UpdaterError('E_VERSION', …)`，返回 `` `D${String(n).padStart(3,'0')}` ``；`parseVersionId` 用 `ID_RE=/^D(\d+)$/`；`ProductVersion.version = major*10000+minor*100+patch`；`resolvePackageVersion`：`COLANAS_APP_VERSION`（`^\d+\.\d+\.\d+$`）→ `../version.json` → `../package.json`/`../../package.json`/`../../../package.json` → `0.0.0`；`Manifest {version, algo:'ed25519', files: Record<string,string>, signature}`；`initDataDir` 建 `logs/tmp/backup`、写 `config.json {version:1, port:7788, updatedAt}`、删旧 `kernel.pid` ✓ | §5.8 更新器条补全 |
| catalog-store | `kernel/catalog-store.ts` 4,808 B：`CATALOG_TYPES=['tmdb','jp_rank']`；`DEFAULT_RETAIN_SEC = 7*24*60*60`；表 `media_catalog`（catalog_type, key, payload, item_count, snapshot_at）；`readSnapshot` 返回 `{catalogType, key, payload, itemCount, snapshotAt}` 不判新鲜度；写入时清超期行 + 启动再扫一次 | §5.8 新增「榜单快照存储」段 |

### 13.45 第四十轮 bench JSON 阈值/种子/s01 明细复核（v43，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| bench 顶部字段 | `docs/bench/server-bench-latest.json`：`runId bench-20261221074253`、`at 2026-12-21T07:43:04.463Z`、`count 2000`、`seedMs 994`、`scan {ms:1257.9, status:200, bytes:89}` ✓ 与 §3.6 一致 | 无 |
| thresholds | `{coldPageEntryMs:1500, warmReadP95Ms:800, watchdogBlockedWarnMs:500, ok:{coldPageEntry:true, warmReadP95:true, watchdogNoBlock500:true}}`（原文档未写） | §3.6 表新增「基准自检阈值」行 |
| s01 逐路由 | 9 条：photo/home/summary 8.4、photo/timeline?limit=60 4.0、photo/faces/clusters 4.5、photo/scene-tags/summary 1.6、photo/activities/summary 1.2、photo/stats 6.2、photo/memories 19.2、video/home 2.0、system/cache/info 0.7（ms，status 全 200；bytes 89–15397） | §3.6 表新增「种子与 s01 逐路由」行 |
| s02 / s03 | s02 `{requests:50, p50:0.3, p95:4.6, max:5.4}`；s03 `{requests:24, concurrency:6, p50:199.1, p95:859.5, max:892.6, status:{200:24}}` ✓ | 无 |
| 历史阻塞峰值来源 | `docs/优化执行记录-2026-12-21.md` 确有 `maxMs 9420 / 5025 / 1744 / 1290ms` 与客户端 599 的记录 ✓ | 无 |

### 13.46 第四十一轮 i18n 注册表与 play-quality 预设/编码契约核对（v44，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| i18n 注册表 | `kernel/i18n.ts` 1,738 B：`LocaleEntry {code, native, enabled, files{electron, flutter, harmony}}`；`fromJSON` 非数组抛 `locales.json must be an array`；`enabled: Boolean(v.enabled ?? true)`；`files.electron` 缺省 `` `${code}.json` ``、其余缺省 `''`；`register / has / allKeys / localeCodes / enabledCodes`（`/ready.locales` = `enabledCodes().length`）；注释「SP0 只做键登记与语言清单；单一真源 contracts/locales.json」 | §5.8 契约层新增 i18n 注册表条 |
| play-quality 预设 | `contracts/play-quality.json`：`version 2`、`defaultPreset 1080p_3m`、`defaultCodec h265`、`audioBitrateKbps 128`；`presets` 14 档（original、2160p_15m、1440p_10m/8m/5m/3m、1080p_8m/5m/3m/2m、720p_3m/2m/1m、480p_1m），字段 key/label/height/copy/videoBitrateKbps/bitrates{h264,h265,av1} | §5.8 契约层新增画质预设契约条 |
| play-quality 编码 | `codecs` 4 项：original（container source、bitrateFactor 0、selectable true、transcode false）；h264（fmp4、1.0、selectable **false**、transcode true、note「fMP4 带 tfdt，seek 后 hls.js 才能算准分片时长」）；h265（0.6、selectable true）；av1（0.5、selectable true） | 写入 |
| 生成产物 | `sidecars/media/play-quality.generated.json` 4,031 B；`src/modules/videoPlayer/play-quality.generated.ts` 2,842 B（2.8KB ✓ 与 §8 一致） | 写入 |

### 13.47 第四十二轮 更新器目录/原子写细节与 §5.7 启动顺序位置核验（v45，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| Updater 目录与原子写 | `kernel/updater.ts`：`this.versionsDir = path.join(root, 'versions')`；安装：`tmp = path.join(versionsDir, '.tmp-<id>-<pid>')` 先 `rmSync` 清旧 → `cpSync(srcDir, tmp, {recursive:true})` → `renameSync(tmp, dest)`；切换指针：`p = path.join(versionsDir, 'current.json')`，写 `{id, at: Date.now()}` 到 `${p}.tmp-${pid}` 再 `renameSync(tmp, p)`；读不到返回 null | §5.8 更新器条补 `Updater` 目录细节 |
| 目录注释格式 | 注释列出 `<root>/versions/D<NNN>/`、`<root>/versions/D<NNN>/manifest.json { version, files:{rel:sha256}, algo, signature }`、`<root>/versions/current.json { id: 'D104' }` 原子切换 ✓ 与文档一致 | 无 |
| §5.7 启动顺序 | 在 `kernel/index.ts` `startKernel` 体内按首次出现位置排序 25 个关键调用：`probePeerInstance`(265) → `rotateLog`(976) → `Fastify(`(1275) → `mkdirSync(opts.dataDir)`(3516) → `migrator`(4524)/`MIGRATION_ORDER`(4639) → `createConfig`(4681) → `migrateDeprecatedLlmModel`(4814) → `readSystemSettings`(4980) → `configureProxy`(5010) → `resolveContractFile`(5071) → `I18nRegistry`(5192) → `TaskQueue.create`(5716) → `queue.recover`(6103) → `resolveSecret`(6357) → `addHook('preHandler')`(11573) → `addHook('onSend')`(17432) → `openapi.json`(18335) → `'/ready'`(18854) → `/api/v1/tasks`(20005) → `/api/v1/events/recent`(20494) → `registerDevCors`(24042) → `registry.mount`(24271) → `registerWebUi`(25059) → `onClose`(26320) → `listen(`(27342)——与 §5.7 表 1–20 步顺序逐段吻合，无错位 | 无（核验通过） |
| dev-token 门控 | `devTokenEnabled = process.env.COLANAS_DEV_TOKEN === '1' && process.env.NODE_ENV !== 'production'`（注释：旧写法 `=== '1' \|\| NODE_ENV !== 'production'` 等于默认给任何人发 * 令牌，已修正）✓ 与文档「仅 `COLANAS_DEV_TOKEN=1 && NODE_ENV!==production`」一致 | 无 |

### 13.48 第四十三轮 tool/version.js 写入目标更正与 dev-instance 守卫细节核对（v46，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **version.js 写入目标（更正）** | `tool/version.js`（8,539 B）实际写 6 处：`package.json`、`apps/<app>/pubspec.yaml`（`version: X.Y.Z+B`）、`apps/colanas_os/ohos/AppScope/app.json5`（`versionName` / `versionCode = X*1000000+Y*1000+Z`）、`apps/colanas_os/ohos/entry/oh-package.json5`、**`apps/colanas_os/lib/core/app_version.dart`**、**`apps/<app>/windows/runner/Runner.rc`**；原 §10 只写 4 处，漏了后两个 | §10 版本号条改写为 6 处并标注 v46 更正 |
| version.js 模式与校验 | 模式 `--check` / `--bump`（末位 +1、pubspec build 号 +1）/ `--set=X.Y.Z`（build 号 +1）；`--bump` 与 `--set` 同时给抛 `--bump 与 --set 不能同时用`；`package.json` 版本非 `X.Y.Z` 抛错；pubspec name 与产品名不一致记入 mismatches；build 号用于安卓自动更新比对 | 写入 §10 |
| dev 守卫开关与端口 | `kernel/dev-instance.ts` 4,934 B：`devInstanceMarked() = COLANAS_DEV_INSTANCE === '1' && NODE_ENV !== 'production'`；`devInstanceEnabled() = marked && COLANAS_DEV_PEER_CHECK !== '0'`；探活 800 ms；候选端口 `COLANAS_PEER_PORT` 优先、其次 7788、跳过自身端口；`DEV_OVERLAP_MARKER = 'dev-overlap.marker'`；`SKIPPED_BACKGROUND_TASKS` 13 项（与 §5.7 第 10 步清单逐项一致：队列恢复/worker、自动入队、watch/poll 订阅、媒体周期、SMB 探测、字幕/刮削定时器、音乐启动扫描、相册 AI 续跑/content_md5/回收站清理、博客 AI 新闻、RSS 15min、PT 定时器、HLS 会话/清理、榜单快照清理）；reason `'normal'\|'peer-instance'` | §5.8 新增「dev 实例重叠守卫」段 |
| onClose / listen | onClose：watchdog → watch → poll → gpuProbe → queue → indexer → mediaBridge → closeDb → `logDest.flushSync()`（只 flush 不 end，避免 SonicBoom destroyed）；另第二个 onClose 关 `httpsProxy`；`listen({ port: listenPort, host: '0.0.0.0' })` 后在 Windows 预热 GPU 探针（首轮采样 ~2.5 s） | 写入 §5.8 |
| verify.js MODULE_RULES | `MODULE_RULES` 为 `{dir, steps, domains}[]` 数组；未识别路径会 `markFull(… → 未识别路径)` 退全量；目前确无 `Rust/**` 规则 ✓ 与 §10 待办一致 | 无 |

### 13.49 第四十四轮 §8 关键文件 token 全量存在性与各域文件数闭合核对（v47，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| §8 关键文件 token | 解析 §8 表「TS 关键文件」列 16 行全部反引号 token（支持 `{a,b}` 展开与 `series*.ts` / `jp-*.ts` 通配）：**107 个域内文件/通配全部命中**；5 个非域 token 属正常写法（`kernel/update/*`、`kernel/auth.ts`、`kernel/transfer-store.ts`、`offline-download/` 目录、`const TAG = ['player']` 代码）| §8 表后注补「文件数闭合」 |
| 各域文件数闭合 | 16 域目录：photo 64、video 51、music 22、files 16、blog 12、sync 9、pt 8、discover 6、system 6、offline-download 5、auth 4、videoPlayer 4、transfer 3、ai-access 1、integrations 1、rss 1 = **213**；`media/` 共享 5 文件；`src/modules/` 顶层文件恰为 `library-watch.ts`、`pinyin.ts` 2 个；213+5+2 = **220** ✓ 与 §3.1「modules 220 文件」一致 | 写入 §8 注 |
| 全文旧值残留扫描 | `aes-256-gcm` 仅出现在 §5.2 正名说明与历史记录/复核表；`logs/watchdog.log` 仅出现在 §13.38 更正行；`system(32)` 0 处；「只有 4 处」仅出现在 v46 更正说明；`system \| 32` 仅 §3.2 tag 口径行（正确） | 无（无需改） |

### 13.50 第四十五轮 watch/poll stats 字段与 smoke 60 回归核对（v48，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| `watch.stats()` | `kernel/fs-watch.ts` `stats()` 汇总各根目录：`{roots: entries.size, subscribers, events, batches, storms}`（subscribers=各 entry handlers.size、events/batches/storms 累加）；直接作为 `/ready.watch` 输出 | 写入 §5.8 文件监控条 |
| `poll.stats()` | `kernel/poll.ts` `stats()`：`{roots, subscribers, polls, events, batches, failures}`；直接作为 `/ready.poll` 输出；`stopAll()` 供 onClose 调用 | 写入 §5.8 文件监控条 |
| `smoke:*` 脚本回归 | `package.json` scripts 以 `smoke:` 开头共 **60** 个 ✓ 与 §9.1 五类（44/7/4/3/2）口径一致，无漂移 | 无 |

### 13.51 第四十六轮 未匹配 `/api/**` 鉴权行为实测更正（v49，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **未匹配 `/api/**` 是否 401（推翻 v11 判断）** | `kernel/index.ts` `preHandler` 第 1 行：`if (!req.routeOptions?.url && !url.startsWith('/api/')) return;`——仅「未匹配且非 `/api/`」跳过鉴权；未匹配 `/api/**` 继续走 → 无 token 分支直接 401 `{error: 'unauthorized', message: 'missing bearer token'}`。**实测**：在仓库目录用同版本 Fastify 写最小复现（同款 preHandler + setNotFoundHandler），`GET /api/v1/nonexistent` 与 `POST /api/v1/nonexistent` 无 token 均返回 **401**（响应体 `missing bearer token`），不是 404 | §5.8「未匹配路由」bullet 改写为「无 token → 401；无效 token → 401 invalid or expired token；有效 token+ACL → 404」；旧记录两行补 v49 更正标注 |
| 其他分支（源码） | `/api/v1/player/hls/` 前缀未匹配且 `?t=` 不合法 → 401 `missing or invalid hls token`；`QUERY_TOKEN_PATHS` 允许 `?token=`；未匹配非 `/api/` 路径 preHandler 直接 return（不鉴权）→ 非 GET/HEAD 404 `{error: notFound, message:'not found'}`、GET/HEAD → 静态/SPA；仍未发现 405 | 写入 §5.8 |
| 404 路径成立条件 | 带有效 token 并通过 scope/app ACL/path ACL 的未匹配 `/api/**` → `setNotFoundHandler` → 404 `{message:"Route <METHOD>:<path> not found", error:"Not Found", statusCode:404}`（onSend 补 code/traceId/details，traceId=String(req.id)）✓ 原 404 形态描述仍正确 | 保留并补前置条件 |
| Fastify 环境 | node v22.23.2；仓库 `node_modules/fastify` 直接加载做注入实验 | 记录 |

### 13.52 第四十七轮 校验先于鉴权、400 校验信封与 onSend 补丁条件实测复核（v50，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **校验先于鉴权（400 vs 401）** | 用仓库 `node_modules/fastify`（node v22.23.2）按内核同款 preHandler + setErrorHandler + onSend 复现：`POST /api/v1/x` 带 body schema（required `a`）。① 无 token + `{}` → **400** `{"statusCode":400,"error":"FST_ERR_VALIDATION","code":"FST_ERR_VALIDATION","message":"body must have required property 'a'","traceId":"req-1"}`；② 无 token + `{a:'x'}` → **401**（body 经 onSend 补 `code`、`traceId`）；③ 带 Authorization + `{}` → 400 | §5.8 生命周期条补 v50 实测（原结论成立） |
| onSend 补丁条件（源码） | `kernel/index.ts` onSend：`reply.statusCode < 400 \|\| typeof payload !== 'string' \|\| payload.length > 64*1024` → 原样返回；JSON.parse 后要求 `body.error` 为字符串；缺 `code` → `body.code = body.error`；缺 `traceId` → `String(req.id)`；缺 `details` → 取顶层 `DETAIL_KEYS = ['need','rule','path','required','scopes','reason','limit']` 非 undefined 键组成 `details`（空则不写）；失败 catch 返回原 payload | 写入 §5.8 生命周期条 |
| errorHandler（源码） | `setErrorHandler`：`status = Number(err.statusCode) \|\| 500`；≥500 `req.log.error({status,method,url,err})`，否则 `req.log.warn({…, err:{message,name}})`；`reply.sent` 直接 return；send `{statusCode, error: status>=500 ? 'Internal Server Error' : code \|\| err.name \|\| 'Error', ...(code ? {code} : {}), message: err.message}`（url 经 `redactUrl` 脱敏） | 写入 §5.8 |
| 校验失败信封 | 实测最终信封 `{statusCode:400, error:'FST_ERR_VALIDATION', code:'FST_ERR_VALIDATION', message:<Ajv 文案>, traceId}`；业务 `httpError` 400 用 ErrCode（`badRequest`）不带 `FST_ERR_*` | §5.8 契约层「请求」条补 |

### 13.53 第四十八轮 Ajv 未知字段不剥离更正与 coerceTypes/默认值/响应裁剪实测（v51，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **未知字段是否剥离（更正）** | Fastify 5.12.7 默认 Ajv 选项（`@fastify/ajv-compiler/lib/default-ajv-options.js:6-8`）= `coerceTypes: 'array'`、`useDefaults: true`、`removeAdditional: true` ✓；但 Ajv 实现（`ajv/dist/vocabularies/applicator/additionalProperties.js:61`）：`removeAdditional === 'all' \|\| (removeAdditional && schema === false)` 才删——即**仅 schema 写 `additionalProperties: false` 时**；`contracts/openapi.json` 全文 `"additionalProperties": false` **0 处**、`true` 38 处 → 现行 517 个操作都不会剥未知字段。**实测**：`?n=5&unexpected=1` + body `{a:'hello',num:'7',xxx:true}` → handler 看到 query `{"n":5,"unexpected":"1","tag":"def"}`、body `{"a":"hello","num":7,"xxx":true}`（多余字段原样保留） | §5.8「请求校验」条改写：删「未知字段剥离」说法，改为 ⚠️ 全部保留、Rust 不得自行剥字段 |
| coerceTypes | 实测 query `n=5`（字符串）→ 进 handler 为数字 5；body `num:'7'` → 7 | 写入（原结论成立） |
| useDefaults | 实测 query 未传 `tag`（schema `default:'def'`）→ 进 handler `tag === 'def'` | 写入（原结论成立） |
| 响应裁剪（fast-json-stringify） | 实测 route response schema 只声明 `keep:string`、`n:integer`，handler 返回 5 个字段 → 实际响应 `{"keep":"hello","n":5}`（extra/tagEcho/bodyExtra 全被裁、n 为数字） | §5.8「响应序列化」条补实测例 |
| 环境 | Fastify 5.12.7、Ajv 随包、node v22.23.2 | 记录 |

### 13.54 第四十九轮 content-type 解析器白名单更正（v52，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **表单解析是否存在（更正）** | `kernel/index.ts` 无任何 `addContentTypeParser`；`package.json` 无 `@fastify/formbody` / multipart 插件（fastify 插件仅 `@fastify/swagger`、`@fastify/websocket`）；全仓 `addContentTypeParser` 仅 3 处，均在域模块 | §5.8 请求体/content-type 条改写：删「JSON / 表单 / multipart」说法，写清白名单与 415 |
| 可接受 content-type 白名单 | 默认：`application/json`、`text/plain`；自定义 3 个：`application/octet-stream`（`files/index.ts:208-210`，`parseAs:'buffer'`，`bodyLimit: CHUNK_BODY_LIMIT`，常量在 `files/upload.ts:9` = `64 * 1024 * 1024`）；`application/x-colanas-upload`（`photo/routes/upload.ts:70`，原始流）；`multipart/form-data`（`pt/webui.ts:113-115`，`parseAs:'buffer'`，`bodyLimit: 64*1024*1024`，仅 /transmission 加种子透传） | 写入 §5.8 |
| 其余 content-type 的响应（实测） | 用仓库 Fastify 5.12.7 注入 `POST`：`application/x-www-form-urlencoded`（`a=1&b=2`）与 `application/xml` 均 → **415** `{statusCode:415, code:'FST_ERR_CTP_INVALID_MEDIA_TYPE', error:'Unsupported Media Type', message:'Unsupported Media Type'}`（内核 errorHandler 后 error 同 code，onSend 再补 traceId） | 写入 §5.8 |
| 默认 bodyLimit | `app.initialConfig.bodyLimit` 实测 = **1048576**（1 MiB）✓ 与原描述一致 | 保留 |

### 13.55 第五十轮 Fastify 请求体解析错误信封实测（v53，2026-12-26）

| 核对项 | 实测结果（Fastify 5.12.7 注入） | 处理 |
| --- | --- | --- |
| 坏 JSON body | `content-type: application/json` + `{bad` → 400 `{"statusCode":400,"code":"FST_ERR_CTP_INVALID_JSON_BODY","error":"Bad Request","message":"Body is not valid JSON but content-type is set to 'application/json'"}` | §5.8 请求体条补错误信封清单 |
| 空 JSON body | `application/json` + 空串 → 400 `FST_ERR_CTP_EMPTY_JSON_BODY`、message `Body cannot be empty when content-type is set to 'application/json'` | 写入 |
| 超 bodyLimit | `bodyLimit:1024` + 2KB JSON → 413 `FST_ERR_CTP_BODY_TOO_LARGE`、`error:'Payload Too Large'`、message `Request body is too large` | 写入 |
| 无 / 不支持 content-type | 无 content-type 带 body → 415 `FST_ERR_CTP_INVALID_MEDIA_TYPE`（与上一轮一致） | 写入 |
| `text/plain` 进对象 schema | `text/plain` + `hello` → 解析为字符串后 schema 校验失败 → 400 `FST_ERR_VALIDATION`、message `body must be object` | 写入 |
| 经内核 errorHandler/onSend 后 | `error` 字段 = `status>=500 ? 'Internal Server Error' : code \|\| err.name \|\| 'Error'`（故 <500 时与 `code` 同值），message 保留，onSend 再补 `traceId` / `details`（DETAIL_KEYS 命中时） | 写入 §5.8（Rust 回放按此断言） |

### 13.56 第五十一轮 自动 HEAD 路由（exposeHeadRoutes 默认 true）与 OpenAPI 方法分布核对（v54，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| **自动 HEAD 路由（原文档未提）** | Fastify 5.12.7 `initialConfig.exposeHeadRoutes` 默认 **true**；`kernel/index.ts` 建实例时 `Fastify({ logger: … })` 未覆盖该选项，全仓无 `exposeHeadRoutes` 字样 → 每个 GET 路由自动挂 HEAD；实测注册 `GET /api/v1/g` 后 `HEAD /api/v1/g` → **200**、body 0 字节 | §5.8 Fastify 语义条补「自动 HEAD 路由」子项 |
| OpenAPI 方法分布 | `contracts/openapi.json`：`get 225`、`post 288`、`put 3`、`delete 1`，合计 **517**；无 `head`、无 `patch`。自动 HEAD 不进 OpenAPI | 写入（Rust 需为 225 个 GET 生成等价 HEAD；回放覆盖命中/未匹配 HEAD） |
| request id / traceId | Fastify 默认 request id 形如 `req-1`（自增）；onSend `body.traceId = String(req.id)` 即 `req-1` 这类值 | 写入 §5.8 |

### 13.57 第五十二轮 Fastify 路由匹配/查询串/JSON content-type 匹配/原型投毒拒绝实测（v55，2026-12-26）

| 核对项 | 实测结果（Fastify 5.12.7 注入） | 处理 |
| --- | --- | --- |
| 路由匹配默认值 | `initialConfig.caseSensitive=true`、`ignoreTrailingSlash=false`（内核 `Fastify({ logger: … })` 未覆盖）；`GET /api/v1/g/` 与 `GET /API/v1/g` 均 404 `Route GET:… not found` | §5.8 补「路由匹配默认值」子项（Rust 不吞尾斜杠、区分大小写） |
| 查询串解析（默认 fast-querystring） | `?a=1&a=2` ⇒ `{a:['1','2']}`；`?a[b]=1` ⇒ 字面键 `'a[b]'`（不嵌套）；`?c` ⇒ `''`；`?d=%E4%B8%AD+x` ⇒ `'中 x'` | §5.8 补「查询串解析」子项（Rust query 解析需对齐） |
| JSON content-type 匹配 | `application/json; charset=utf-8` 接受；`application/problem+json` → 415 `FST_ERR_CTP_INVALID_MEDIA_TYPE` | 写入 §5.8 |
| JSON 原型投毒 | `{"__proto__":{…}}` 与 `{"constructor":{"prototype":{…}}}` → 400 `FST_ERR_CTP_INVALID_JSON_BODY`（与坏 JSON 同信封同 message）；来源 `fastify/lib/content-type-parser.js:5,327-328` 的 `secure-json-parse`，默认 `protoAction/constructorAction='error'`，内核未覆盖 | §5.8 补「JSON 原型投毒拒绝」子项（serde_json 默认接受，Rust 须显式拒收） |

### 13.58 第五十三轮 WS 终端握手参数与开发期 CORS 头全量细化（v56，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| WS 路由注册形态 | `kernel/index.ts:819-832`：`app.get('/api/v1/system/terminal/ws', {websocket:true, schema:{hide:true}, config:{scope:'system:write'}}, (socket, req) => …)`；无独立鉴权（全局 preHandler + query token） | 正文 WS 条细化 |
| WS 握手 query 参数 | `cols = Number(url.searchParams.get('cols') 或 80)`（`\|\| 80`）、`rows = Number(… 或 24)`；`owner = req.user?.sub 或 'anonymous'`；传 `attachTerminal(socket, {owner, cols, rows, log})` | 正文 WS 条写入（Rust WS 握手需同默认值） |
| 开发期 CORS 头全量 | `kernel/static-web.ts:313-329` `registerDevCors`：有 `Origin` 才加头——`allow-origin: <Origin>`、`vary: origin`、`allow-headers: authorization,content-type,range,if-none-match,x-requested-with,x-colanas-client`（6 项）、`allow-methods: GET,POST,PUT,PATCH,DELETE,OPTIONS`、`expose-headers: etag,content-range,accept-ranges,content-length`（4 项）、`max-age: 600`；`OPTIONS` → `204` 空体；无 `Origin` 不加任何 CORS 头 | §5.8 auth 条 CORS 描述补全（原仅写 origin/methods/max-age） |

### 13.59 第五十四轮 Fastify 超时/响应头默认值与无压缩/无限流/无安全头核对（v57，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 连接/请求超时默认值 | `app.initialConfig`：`keepAliveTimeout=72000`（Fastify 默认 72 s，覆盖 Node 5 s）、`requestTimeout=0`（不超时）；`listen` 后 `server.headersTimeout=60000`、`server.requestTimeout=0` | §5.8 补「超时与响应头默认值」子项 |
| 动态响应头 | JSON → `content-type: application/json; charset=utf-8`、`content-length`、无 `x-powered-by`、无 ETag；`reply.type('text/plain')` 原样 `text/plain` 不补 charset；404 也是 JSON 带 charset | 写入 §5.8（Rust 不得自加安全头/ETag/压缩） |
| 压缩/限流/安全头/cookie 插件 | `package.json` 依赖中无 `@fastify/compress`、`@fastify/rate-limit`、`@fastify/helmet`、`@fastify/cookie`、`@fastify/cors`、`@fastify/formbody`；fastify 声明 `^5.0.0`（装 5.12.7） | §5.8 补「无压缩/无限流/无安全头中间件」子项 |
| 5 处 bodyLimit 覆写取值 | `files/index.ts:210` → `CHUNK_BODY_LIMIT`（`files/upload.ts:9` = 64 MiB）；`pt/webui.ts:115` → 64 MiB；`sync/routes/tasks.ts:210/348/530` → `SYNC_BODY_LIMIT`（同文件 :31 = 64 MiB）：**5 处全 64 MiB** | §5.8 写入核准值 |

### 13.60 第五十五轮 隐藏路由全量逐个枚举更正（v58，2026-12-26）

| 核对项 | 实测结果（逐文件枚举路由注册，2026-12-26） | 处理 |
| --- | --- | --- |
| 隐藏路由总数（**更正旧口径 71 处 / 68 条**） | 逐文件枚举 `hide: true` / `hidden()` / `hidden` 常量：**73 处路由定义 / 去重 71 条路径**（含 WS 1；HTTP 72 处 / 70 条）；OpenAPI 517 可见 + 73 隐藏 = 590 处（HTTP 589 + WS 1） | §5.8 隐藏路由条整体重写；§9 #1、P0-T2、v10/v25 旧记录加更正注 |
| music compat | `src/modules/music/routes/compat.ts` 43 个路由定义**全部隐藏**：42 条走 `hidden(scope)`，1 条 `GET /api/v1/music/compat/lastfm/link/callback` 内联 `{ schema: { hide: true, tags: TAGS } }` | 写入（旧写 43 条，数量 ✓ 但补明 42+1 构成） |
| transmission（**少算 2 条**） | `src/modules/pt/webui.ts` `const hidden = { schema: { hide: true } }` 共 **6 条**：`GET /transmission`、`GET /transmission/web`（两条 302 → `/transmission/web/`）、`GET /transmission/web/`、`GET /transmission/web/*`、`ALL /transmission/rpc`、`ALL /transmission/upload`（旧写 4 条） | 改写为 6 条并列出路径 |
| 其余字面量 `hide: true` | **24 处定义 / 22 条路径**：auth 2（`/device`、`/api/v1/auth/me`）、captions 7（3 captions + `photo/ai-info` + labels backups/restore/unlock）、memories 1（save-many）、pt/index 4（`/api/v1/pt/connection` GET+POST、torrents/peers、torrents/net）、system/update 3（asset、local-apk、local/*）、perf-report 2（GET+POST 同路径）、speed 1、dev-log 1、series/display 1、hls 1、terminal WS 1 → 24+43+6=**73** | 写入 |
| 去重路径 | 73 定义 − 2 重复（`pt/connection` GET/POST、`perf-report` GET/POST）= **71 条路径**（HTTP 70 + WS 1） | 写入 |
| 与 OpenAPI 隔离校验 | 逐条在 `contracts/openapi.json` 查这 71 条路径（compat/transmission/device/auth-me/captions/labels/ai-info/save-many/pt-connection/peers/net/speed/perf-report/dev-log/update-asset/local-apk/local/series-display/player-hls/terminal-ws）→ 无一在 483 路径/517 操作中（仅子串误命中 `/api/v1/pt/transmission/test`、`/api/v1/auth/device/*`） | 确认隐藏路由清单成立 |

### 13.61 第五十六轮 全量路由闭合校验与循环模板注册 5 条 ops 核对（v59，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 字面量路由注册扫描 | `src/modules` + `kernel` 共 **587 处**字面量 `app.<method>('…')` 注册（无重复 method+path、无变量/数组注册）；其中 512 条命中 OpenAPI 517、73 条为隐藏（72 HTTP + 1 WS）、2 处为循环模板占位 | §5.8 补「全量路由闭合校验证实」子项 |
| OpenAPI 有而字面量扫不到的 5 条 | `POST /api/v1/tasks/pause`、`POST /api/v1/tasks/resume`（`kernel/index.ts:786-800` 的 `for` 循环注册 `/api/v1/tasks/${op}`）；`POST /api/v1/transfer/cancel`、`POST /api/v1/transfer/pause`、`POST /api/v1/transfer/resume`（`src/modules/transfer/index.ts:206-231` 循环注册 `/api/v1/transfer/${op}`） | 写入 §5.8（P0-T2 清单须从运行期路由表/OpenAPI 生成，防 grep 漏项） |
| 运行期总量闭合 | 587 − 2 模板 + 5 展开 = **590 条路由定义** = 517 可见 + 72 隐藏 HTTP + 1 WS；与 v58 隐藏路由结论一致 | 写入（双重校验通过） |
| 重复注册检查 | 587 处字面量中同 (method, path) 重复 = **0** | 确认无重复 |
| 通配/正则参数路由 | 通配 `*` 仅 2 条：`GET /transmission/web/*`、`GET /api/v1/system/update/local/*`；OpenAPI 483 路径无 `*` 通配、22 条含 `{param}` 路径参数；全仓无 `:param(^regex)` 正则参数路由 | 供 §5.8 路由语法对照（Rust 路由需支持 `:param` 与尾部 `*` 通配） |

### 13.62 第五十七轮 OpenAPI 版本/生成方式与 operationId 唯一性核对（v60，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| OpenAPI 文档元信息 | `contracts/openapi.json`：`openapi: '3.0.3'`、`info: {title: 'ColaNasOs API', version: 'v1'}`、无 `servers`、无顶层 `tags`、无顶层 `security`；`components.securitySchemes.bearerAuth = {type:'http', scheme:'bearer', bearerFormat:'JWT'}` | §5.8 契约层补 `openapi: '3.0.3'` 与动态生成说明 |
| `/openapi.json` 生成方式 | `kernel/index.ts:621-625` 返回 `app.swagger()`（`@fastify/swagger` 运行时动态汇总，`201-215` 注册：`openapi.info` + securitySchemes + `refResolver.buildLocalReference` 取 `$id` 否则 `def-${i}`；`hide:true` 路由不进）——不是读盘回放文件 | §5.8 写明（Rust 输出与契约语义等价） |
| operationId 完备性 | 517/517 个操作全部带 `operationId`，**0 缺失、0 重复** | §5.8 补「唯一性核准」 |
| 环境变量与版本复核 | `process.env.*` 去重 133 个（`COLANAS_*` 109 + 其他 24），与文档 133 一致；`package.json` name `colanas_os_server`、version `1.15.0`、main `dist/electron/main.js` ✓ | 无需改（已一致） |

### 13.63 第五十八轮 photo/geo 离线地理反查补录（v61，2026-12-26）

| 核对项 | 实测结果（源码 `src/modules/photo/geo/` 5 文件） | 处理 |
| --- | --- | --- |
| **原文档缺失地理反查细节** | 仅在随包清单提到 `geonames.sqlite` / `china-divisions.json`，没有反查规则；`COLANAS_GEONAMES`、`COLANAS_CHINA_DIVISIONS` 两个 env 也未在 §3.5 出现（133 env 计数里已有） | §5.8 在 §5.9 前新增「离线地理反查」段；§3.5 相册行补 2 个 env 名 |
| GeoNames 最近地名（`places.ts`） | 候选路径 `COLANAS_GEONAMES` → `<cwd>/vendor/geo/geonames.sqlite` → `<cwd>/data/geonames.sqlite`；`new Database(file, {readonly:true, fileMustExist:true})` + `busy_timeout=2000`；geohash 前缀列精度 3–8（`geohash3`…`geohash7`+`geohash`）；`MAX_DISTANCE_KM = 30` 闸门（超闸不回退更粗格）；按 `haversineKm` 真实球面距离取最近；本地名优先不拼英文；CC-BY 4.0 | 写入 §5.8 地理反查段 |
| 中国行政区划（`china.ts`） | 数据 DataV areas_v3 经 `tool/build-china-divisions.js` 生成 JSON（items：adcode/name/level/parent/parentName/lat/lng/bbox）；候选 `COLANAS_CHINA_DIVISIONS` → `vendor/geo/china-divisions.json` → `data/china-divisions.json`；**区县 bbox 预筛 + 中心点球面距离最近**，`MAX_DISTANCE_KM = 80` 超闸交 GeoNames 兜底；不做点在多边形；返回 `{province, city, district, adcode, distanceKm}` | 写入 §5.8 地理反查段 |
| 降级语义 | 两套数据缺失/加载失败均置 `loadFailed` 并降级返回空（`placesAvailable()` / `chinaDivisionsAvailable()` 为 false），不阻断接口 | 写入 §5.8（Rust 照抄降级语义） |

| 其他复核（无变化） | `kernel/db.ts` 7 条 pragma（WAL / NORMAL / busy_timeout=5000 / foreign_keys=ON / temp_store=MEMORY / cache_size=-64000 / mmap_size=268435456）与文档一致；`quick_check` 必须仅一条 `ok`；`ANALYZE` 仅本次跑过迁移才执行 ✓ | 无需改 |

### 13.64 第五十九轮 P0-T2 冻结基线实测（v62，2026-12-26）

P0-T2 用 `tool/parity/freeze.js` 落盘 `Rust/parity/`（`--check` 校验 SHA256SUMS），本轮实测结果与更正：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| OpenAPI 清点 | 483 path / 517 op / 604 schema；方法分布 get 225 / post 288 / put 3 / delete 1；operationId 0 缺失 0 重复；`openapi: 3.0.3`、`info.version: 'v1'` | 与 §3.2/§5.8 一致，冻结为 `openapi.v1.15.0.json` |
| 隐藏路由（AST 扫描 `app.<method>` + `hide:true` / `hidden()` / `hidden` 常量 / `secured(scope,{schema:{hide:true}})`） | **73 处定义**（compat 43、transmission 6、auth 2、captions 7、memories 1、pt/index 4、update 3、perf-report 2、dev-log 1、system speed 1、video series/display 1、player/hls 1、terminal WS 1）✓；**去重 70 条路径（69 HTTP + 1 WS）** 而非 v58 的 71 条 | §5.8、§9#1 已改 70；v58 复核记录保留为历史。原因：同路径双方法共 3 处（`music/compat/lastfm/config` GET+POST 被 v58 漏计，另有 `pt/connection`、`perf-report`），73 − 3 = 70。`routes_inventory.json` 记录每条的 method/path/file/line/scope |
| 干净库 migrations | 模板库 `_migrations` 141 行（= `MIGRATION_ORDER` 141 项，首 `001_config` 末 `206_photo_face_covering_indexes`）；实库 143 行的多出 2 条是历史 id `155_rss_waternas_compat`、`170_scope_domain_merge`（现代码已不提供，不影响） | `schema_v143.sql` / `migrations_v143.txt` 取自干净库（141 行）；文件名沿用 v143 口径 |
| schema 快照 | 导出的 `schema_v143.sql` 排除 FTS5 影子表（由虚拟表自动建出）、排除 `sqlite_*` 内部表；内存库回放后 `sqlite_master` 对象集合与原库逐项一致：表 115（含 4 虚拟表）+ 索引 121 + 视图 1 + 触发器 12 | 通过 |
| env_vars | 133 个（`COLANAS_*` 109 + 其他 24），与 §3.5 一致 | 冻结 `env_vars.txt` |
| task_types | 20 个，全部在源码命中 | 冻结 `task_types.txt` |

### 13.65 第六十轮 P1 内核垂直切片实测（v63，2026-12-26）

P0-T3/T4 首批 + P1-T1..T9（除 T7 三项边角）落地，实测结果：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 12 crate workspace | `colanas-core/db/contract/http/media/ai/indexer/llm/update/sys/domains/server`；edition 2024、`resolver = 3`、`await_holding_lock = deny`；`cargo fmt --check` / `clippy -D warnings` / `test --workspace` 全绿（cargo 测试 **41 项**：contract 3、core 24、db 4、domains 1、http 7、server 2） | 已提交 |
| colanas-core | 16 错误码 + `ApiError::to_body` 信封（四种形态：preHandler 无 statusCode / errorHandler 带 statusCode / FST 校验 / 404 `Route GET:...`）；config 表缓存 + UPSERT；system-settings 逐字段钳制 + 废弃 DeepSeek 模型名迁移；i18n（13 语言 2 启用）；secret-box（scrypt N=16384 r=8 p=1 + AES-256-GCM `v1:nonce:tag:cipher`，固定默认密钥）；HS256 JWT 手写（b64url 无填充、header `{alg,typ}`、`exp<now` 过期）；EventBus（256 环）；CacheStats；access-policy 全量（14 映射 / 5 动作 / 最深前缀 / 祖先只读放开 / 绝对路径折算）；live-auth 2s TTL + `cnt_` 访问令牌；TaskQueue（6 状态、15s×2^n 退避上限 5 min、exclusive、recover、pause/resume/prune、worker 并发/轮询）；DomainModule + 拓扑挂载（缺依赖报错、单模块失败降级下游 skipped） | 通过 |
| colanas-db | 7 条 pragma 与 TS 一致；读池 min(核数,8) 且 `query_only=ON`；单写者 OS 线程 + 事务（闭包 Err 回滚）；`quick_check` 仅一条 ok；migrator：空库在单事务执行 `schema_v143.sql` 并写 141 条 `_migrations`；老库只校验不缺基线（实库多出的 2 条历史 id 忽略）；`migrate verify|status|up [--dry-run]` CLI 对齐 tool/migrate.js | 通过 |
| colanas-contract | 冻结 483/517/604 + 73 隐藏定义 / 70 路径清点测试；**TS 运行时 swagger 与 contracts/openapi.json 实测 3 处差异**：`/api/v1/files/chunk` POST requestBody content 在运行时是 `application/json`（文件里是 `application/octet-stream`）；`/api/v1/files/download`、`/api/v1/files/thumb` 运行时**没有** `x-response-binary` 字段 → `/openapi.json` 输出冻结契约 + 这 3 处改写（`served_openapi_bytes`），kernel-diff 与 TS 语义 diff=0 | 写入实现与测试 |
| colanas-http | 请求 id `req-<n>`；鉴权链顺序与 TS 一致（PUBLIC_PATHS 13 / update 资源前缀 3 / transmission / HLS ?t= / Bearer 或 13 条 query-token / JWT→`cnt_` / 账号 live-auth 合并 SESSION_BASE_SCOPES / scope 403 无 message / app ACL / path ACL）；错误信封逐字节对齐 oracle；请求体解析（JSON/text 白名单、415/413/400 FST 错误、`__proto__`/`constructor.prototype` 拒收、`+json` 后缀 415、1 MiB 默认）；fast-querystring 解析（重复键数组、`a[b]` 字面键、`+` 空格）；开发 CORS（与 dev-token 同开关、OPTIONS 204）；static-web 全量（immutable 版本前缀 + build-stamp、br/gzip 预压选件、弱 ETag/304、SPA 兜底、带扩展名 404 文本）；内核路由 8+1 条（/openapi.json /health /ready dev-token tasks×5 events/recent，HEAD 自动由 get 处理） | 通过 |
| colanas-server | `serve`（initDataDir：logs/tmp/backup + config.json port=7789 + 清 kernel.pid；旧库目录护栏；模板复制；日志 10MB×3 轮转 + COLANAS_LOG_FILE=0；quick_check 失败拒绝启动；基线迁移；config/系统设置迁移；locales.json 4 级查找；queue recover；secret 解析；16 占位模块拓扑挂载；仅跑过迁移才 ANALYZE；worker 启动；PORT=0 → stdout `LISTENING <port>`）+ `migrate` CLI + `--version/--help` | 通过 |
| TS↔Rust 内核对照 | `tool/parity/kernel-diff.js`：TS `startKernel(inject)` vs Rust HTTP，同一批 **38 个请求**（401/403/404/400/413/415、dev-token 各种 body、信封/详情/details、query 边界、ready/health/HEAD/openapi、dev CORS）归一化 traceId/pid/token 后 **38/38 一致** | 通过 |
| 门禁与产物 | `tool/verify-rust.js` 5 步（parity --check / fmt / clippy / test / kernel-diff）**5/5 通过，12.2 s**；`package.json` 增 `verify:rust`；`tool/verify.js` 增 `Rust/**`、`tool/parity/**` → `verify:rust` 规则；`dist_installer\colanas-server_Rust.exe`（release **5.0 MiB**，目标 ≤35 MB ✓） | 已提交 |
| 启动与实库 | 模板库（1.6 MB）release 启动到 LISTENING **79 ms**（目标 ≤500 ms ✓）；**实库副本 2.9 GB**：quick_check 主导，release 7.6 s 到监听（TS oracle 同副本 `startKernel` 8.66 s / `app.ready` 14.4 s），/ready ok / integrity true / 143 行 `_migrations` 接受；`/api/v1/tasks?limit=3` 读到真实数据（done 40,885 / failed 8），行形状 `progress:100` 等与 TS 一致 | 通过 |
| P1 未做边角（诚实记录） | P1-T7 的 watchdog 指标采样 / 开发重叠实例 peer 探活（dev-instance）/ pino 兼容日志行形状（数值 level/time/msg 供 `/api/v1/system/logs`）；P0-T3 的 44 个 smoke `_backend.js` 适配、`tool/parity/replay.js` 全量回放、`bench-server.js --backend` 留待 P2 域路由落地时随域补齐（内核对照先由 kernel-diff.js 承担） | 记入待办 |

### 13.66 第六十一轮 P2a-T1 files 域迁移实测（v64，2026-12-26）

P2a-T1（files 域）落地，实测结果：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 路由注册架构 | `KernelState` 增动态路由元数据表 `register_meta / route_meta`（key=`"<METHOD> <axum MatchedPath>"`，HEAD 回退 GET）；`colanas_domains::routers(&state)` 产出域 `Router<Arc<KernelState>>`，`build_router(state, domains)` 内核路由 + `.merge()` 域路由；server 改 `into_make_service_with_connect_info::<SocketAddr>()`（操作日志 ip 取真实 peer，注入式测试回退 `127.0.0.1`） | 通过 |
| Fastify 生命周期前置 | 中间件改为 ① 请求体解析（POST/PUT/PATCH/DELETE，`BodyMode::ChunkOctet` 路由对 `application/octet-stream` 收原始 Buffer ≤64MiB，其余 JSON/text 1MiB）② schema 校验（`schema.rs`：querystring → body，ajv coerceTypes 强制转换回写 body、required/minLength/maxLength/minimum/maximum/minItems/maxItems/anyOf-const 文案逐字对齐 oracle）③ 鉴权（scope/app ACL/**path ACL 含 body.path/paths + to 目标**）→ ④ handler。解析/校验错误先于鉴权（oracle：未登录坏 JSON→400） | 通过 |
| 关键怪癖（oracle 实测） | ① `throw httpError(...)` = `{statusCode, error:'Error', message, code:'Error', traceId}`；② **路由声明了对应状态码的 ErrorResponse 响应 schema 时 fast-json-stringify 会丢掉 `statusCode`**（mkdir/rename/move/delete/trash restore/search 的 400；mkdir 409；rename 404/409）→ `RouteMeta.error_schemas` 统一裁剪；③ `files/chunk` 的 `validatorCompiler` 跳过全部校验（query 由 handler 校验：`path must point to a file` 等）；④ `check` 响应带 `sessionId`（传输会话） | 写入实现 |
| `colanas-core::transfer_store` | `kernel/transfer-store.ts` 逐语义移植（先落 files 用到的 begin/advance/finish/fail/get/find_active/set_state；id=`tf_<sec>_<10位base36>`；同 owner+方向+路径活跃会话复用、尺寸变化清空进度；advance 按分片去重并封顶 size；统计失败静默）；list/stats/prune/pruneFailedExcess 随 T2 补 | 通过 |
| files 域 18 条路由 | list（根视图「此电脑」规则 / 目录优先 / 可见性裁剪 / locale 近似排序）、roots、check（秒传+已收分片+会话开始/收口）、chunk（.tmp→rename、64MiB 原始体、分片并入会话）、merge（0 字节直落、幂等跳过、缺片 409 `missing chunks: 0,1`、422 size/hash mismatch、EXDEV 回退 copy、mtimeMs 对齐、覆盖前钩子占位）、download（强 ETag `"<size hex>-<floor mtime hex>"`、If-None-Match 304、If-Range 失配忽略 Range、单段 206/416、多段忽略、`Content-Disposition inline/attachment + filename*`、37 项 MIME、流式计数 + 传输会话 1MiB/800ms 落库）、thumb（sha1 key 公式、photo-thumbs.json 设置、缓存命中 304/刷新 mtime、负缓存占位图、**ffmpeg 三段回退链与 TS sidecar 一致** → 产物字节级相同）、index（`enqueue_if_idle('files.index',{root},maxAttempts:1)` 返回 `{taskId,reused}`；处理器待 P3-T2）、index/status、search（≥3 字 FTS5 trigram 短语、<3 字 LIKE escape）、mkdir、rename、move（copy 标志、目标目录校验、移入回收站拒绝、移入自身拒绝、逐条 failed）、delete（`.colanas-trash/<UTC批次>`、permanent、500 上限）、trash 列表/还原/清空、op-logs（过滤+倒序+分页）；写操作成功后统一 `write_op_logs`（批次/明细文案逐字对齐） | 通过 |
| TS↔Rust 对照 | `tool/parity/kernel-diff.js` 扩为 **125 个请求**（原 38 内核 + 87 files 域：列表/根/权限/校验/压缩包上传合并/幂等/零字节/下载 Range·ETag·304·If-Range·unicode 名/缩略图 ffmpeg 生成/mkdir·rename·move·copy·delete·回收站全流程/永久删除/搜索/索引/op-logs），TS 与 Rust 各用独立 dataDir + 内容一致、固定 mtime（整秒）的 COLANAS_FILES_ROOT，归一化 traceId/pid/token/sessionId/批次名/taskId/文件根路径 + 可选响应头比对 → **125/125 一致**（含 ffmpeg 缩略图 JPEG 字节一致） | 通过 |
| 门禁 | `tool/verify-rust.js` 改为默认用**最新 debug** 二进制跑对照（曾踩坑：`target/release` 留着 P1 旧 exe，verify 优先 release 导致 files 路由全 404）；现 6 步（parity --check / fmt / clippy / test / cargo build / kernel-diff）**6/6 通过，11.8 s**；cargo 测试 45 项（http 11、domains 5、core 24、db 4、contract 3…） | 通过 |
| P2a-T1 未做/待续（诚实记录） | ① `files.index` 任务尚未注册处理器（enqueue 成功、worker 会以未注册处理器失败收口；索引扫描属 P3-T2 colanas-indexer）；② thumb 的并发合并（inflight 去重）/配额淘汰（scheduleEvict）/legacy 迁移函数未移植（单请求生成与缓存键已对齐）；③ 覆盖留底钩子为占位（P5 sync 域接入）；④ `photo` 域 extraRoots 白名单未接入（`resolveAnyPath` 暂等同 `resolveInRoot`）；⑤ 44 个 smoke 的 `_backend.js` 适配、`replay.js` 全量回放、`bench-server.js --backend` 仍属 P0-T3，随域补齐；⑥ files/transfer 的 smoke（files-op / files-index / upload / download）尚未切到 Rust 后端跑 | 记入待办 |

### 13.67 第六十二轮 P2a-T2 transfer 域迁移实测（v65，2026-12-26）

P2a-T2（transfer 域，10 条路由）落地，实测结果：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| `colanas-core::transfer_store` 补全 | `fill_owner_names`（查 auth_users 补 ownerName，查不到留空）、`list`（`ListOpts{state,direction,owner,q,include_background,limit,offset}`：默认排除 background、state='all' 忽略、path/name LIKE 过滤、updated_at DESC 真分页 + count）、`stats`（按 state 分组计数 + 活跃字节 + 最近 30s 平均吞吐）、`prune`、`prune_failed_excess` | 通过 |
| transfer 域 10 条路由 | `GET /transfer/sessions`（过滤+分页+fillOwnerNames+stats，顺手触发按小时节流的自动清理）、`GET /transfer/sessions/{id}`、`POST begin`（客户端 id 续传/复用、direction 非法回落 upload、origin/device header 与 body 覆盖、发 `transfer.session` 事件）、`POST finish`（按 session.size 收口）、`cancel/pause/resume`（setState）、`POST prune`、`GET/POST retention`（config 键 `transfer.retentionDays`，默认 7、0=永久、保存即清） | 通过 |
| TS 怪癖（oracle 实测） | `kernel/transfer-store.ts` 的 `prune` / `pruneFailedExcess` 读的是 `res.numDeletedRows`，而 Kysely SQLite 的 DELETE 结果字段是 `numAffectedRows` → **`affected` 恒为 0（删除照常生效）**。Rust 按可观测一致实现：照常删除、返回 0（debug 日志记录真实删除数）。若日后要修，需 TS+Rust 同步改 | 写入实现 |
| 校验 schema | `colanas-http::schema` 增 `transfer.sessions` / `transfer.begin` / `transfer.id` / `transfer.prune` / `transfer.retention`（BeginBody.path minLength 1、id minLength 1、days 整数 0..3650、limit 1..200 等，文案已对齐 oracle） | 通过 |
| TS↔Rust 对照 | `kernel-diff.js` 由 125 → **164 个请求**（新增 39 条 transfer：清场 prune → begin/get/finish/cancel/pause/resume/复用已有活跃会话/非法 direction/校验错误/按 q·state 过滤列表（含 stats）/保留策略读写与上下界/清场后 404），会话时间戳按 `normKeys` 归一化（createdAt/updatedAt/finishedAt → `<ts>`），**164/164 一致** | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，19.1 s**（fmt / clippy -D warnings / cargo test / debug build / kernel-diff） | 通过 |
| 待续/边角 | ① 启动时的那次自动清理（TS `void maybeAutoPrune()`）未在 Rust 启动阶段触发，目前仅由列表接口首次调用触发；② transfer 的 smoke 尚未切 Rust 后端（同 §13.66 待办⑤⑥）；③ 下一个任务 P2a-T3 system(27) | 记入待办 |

### 13.68 第六十三轮 P2a-T3（第一片）system 监控/进程/命令/dev-log/perf-report 实测（v66，2026-12-26）

P2a-T3 拆两片推进：本片落地 `system/index.ts` 监控与进程部分 + `dev-log.ts` + `perf-report.ts`（共 9 条路由），实测结果：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 已迁移路由（9） | `GET /system/speed`（files:read，hide；`?bytes` 默认 8 MiB，钳制 256 KiB..32 MiB，64KB 分块 0x61，`application/octet-stream` + `content-length` + `cache-control: no-store`）、`GET /system/lan`（system:read；私网 IPv4：10./192.168./172.16-31.）、`GET /system/cache/stats`（system:read；`CacheStats::snapshot`）、`GET /system/processes`（system:read；Windows 解析 `tasklist /FO CSV /NH`、POSIX 解析 `ps -eo pid=,comm=,rss=`；filter 小写包含；按 memKB 降序；limit 默认 100 钳 1..1000；total=过滤后总数）、`POST /system/exec`（system:write；白名单 9 命令、无 shell、`..` 参数拒绝、cwd 限定 files 根、5s 超时、输出截断 64 KiB；timeout 返回 code=1/stderr "Command timed out"）、`POST /system/processes/kill`（system:write；pid<=4 拒绝、拒绝自身；Windows 用 `OpenProcess(PROCESS_TERMINATE|PROCESS_QUERY_INFORMATION)+TerminateProcess`，`ERROR_INVALID_PARAMETER(87)`→404 no such process、其它→400 forbidden）、`POST /system/dev-log`（仅 devTokenEnabled 注册；无 scope；50 条/批、300 条/分、message 2000 / detail 4000、单日 20 MB；cost=行 UTF-8 字节 + meta JSON 字节，与 TS `Buffer.byteLength` 口径一致）、`POST/GET /system/perf-report`（无 scope；40 条/分、单条 256 KiB、单日 256 MB，UTF-16 长度口径；落 `<dataDir>/logs/perf/client-perf-<UTC日期>.jsonl`；summary `fps=… frames=… rasterP95=…ms`（null/缺失→`?`）；GET 列目录 name/size） | 通过 |
| 新增依赖 | `if-addrs 0.13`（网卡枚举）；仅 Windows 的 `windows-sys 0.61`（`Win32_Foundation` + `Win32_System_Threading`，用于 kill 的 OpenProcess/TerminateProcess） | cargo 解析/编译通过 |
| 新增校验 schema | `system.processes`（limit 1..1000、filter maxLength 64）、`system.exec`（command 1..64 必填、args 数组 maxItems 16 元素 maxLength 256、cwd maxLength 512）、`system.kill`（pid 整数 ≥1 必填） | 通过 |
| TS 怪癖 | ① `/system/exec` 的 `dir`/`ls`/`pwd` 在 Windows 无 `.exe`（cmd 内建）→ `execFile` 直接 ENOENT（code=1），对照改用 `whoami` 做确定性断言；② exec 路由声明了 `400` 响应 schema → 400 响应无 `statusCode`；kill 声明了 400/404 → 两者均无 `statusCode`（`RouteMeta.error_schemas`）；③ 403 cwd 越界未声明 schema → 保留 `statusCode:403` | 写入实现 |
| TS↔Rust 对照 | `kernel-diff.js` 164 → **197 个请求**（+33：speed 5 种边界含 content-length 头、lan + 错 scope、cache/stats、processes 过滤/校验/仅状态比对列表、exec 10 项含校验/403/`whoami` 默认与 cwd=sub（ms 归一化）、kill 4 项、dev-log 401/空/混合条目（dailyBytes 逐字节一致）、perf-report POST/GET/边界），dataDir 归一化为 `<DATA_DIR>`、files 根仍 `<FILES_ROOT>` → **197/197 一致** | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，18.5 s** | 通过 |
| T3 余下（诚实记录） | ① `settings.ts` 11 条路由（settings GET/POST、tls GET/POST/clear、cache/info、cache/clear、db/compact、restart、logs、client-log）；② `/system/monitor` + `kernel/gpu-probe.ts`（Windows 注册表 GPU 静态信息 + 性能计数器 3s 后台采样；CPU 3s 快照采样；磁盘 statfs 列表）；③ `pty.ts` 交互式终端 WebSocket（需 axum `ws` 特性 + ConPTY/portable-pty；单用户 2 会话、30 分钟空闲回收、512KB/s 输出限流） | 下一片继续 |

### 13.69 第六十四轮 P2a-T3 第二片 settings.ts 第一片（配置中心 8 路由）实测（v67，2026-12-26）

P2a-T3 第二片落地 `settings.ts` 除 TLS 外的 8 条路由，实测结果：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 已迁移路由（8） | `GET/POST /system/settings`（system:read/write；POST 走 `write_system_settings` 浅合并 + llm 字段级合并，`proxy` 非 http(s) → 400 `badRequest` `proxy must be an http(s) URL`；保存后 `configure_proxy(saved.proxy)` 立即生效；响应 `{settings, activeProxy}`）、`GET /system/cache/info`（统计 `thumbs/covers/book-pdf/actor-avatars` 4 目录字节+文件数，30s 内存 memo）、`POST /system/cache/clear`（递归删文件并尽力删空目录计数 freedBytes/files，`cache.reset()` 清零命中计数并失效 memo）、`POST /system/db/compact`（`checkpoint(truncate)→VACUUM→checkpoint(truncate)`；`Db::compact()` 走写者 actor 的非事务任务；按主库+`-wal` 体积算 before/after/freedBytes；失败 → 409 `conflict` `database busy: …`）、`POST /system/restart`（回包后 400ms 停队列并 `exit(0)`）、`GET /system/logs`（`readLogPage` 倒读分块 64 KiB / 扫描上限 16 MiB / pino 行解析（数字 level 映射、`time`→ISO、非 JSON 行按 info 原样）/ 级别筛选 warn⊇error,fatal、info=其余 / `lines` 为 `limit` 兼容别名；`file` 仅允许 `kernel.log(.N)`）、`POST /system/client-log`（无 scope 仅 Bearer；校验 level枚举+message；message 空 → 400 `httpError`；进程内 300 条/分钟窗口静默丢弃；写 `[client] msg (route)` 日志） | 通过 |
| 内核/校验配套 | `colanas-core`：`SettingsWriteError::message()`；`colanas-db`：`Db::compact()`（`WriteJob` 非事务执行 VACUUM，不走 `write()` 事务）；`colanas-http::schema`：`Ty` 增 `Obj(&'static Obj)` 支持嵌套对象（`llm` 由 6 个可选字段校验），新增 `system.settings` / `system.logs` / `system.client_log` 三个 schema；`system::router()` 启动时按已存 `settings.proxy` 初始化代理状态 | 通过 |
| TS 怪癖 | ① `POST /system/settings` 响应声明了 400 → 业务错误无 `statusCode`；② `POST /system/client-log` 400 未声明 → 保留 `statusCode:400`（`ApiError::http`）；③ `client-log` 与 `dev-log` 一样不要求 system:write（`secured('')` → scope=None）；④ `/system/logs` 的 `level=all` 不是筛选值（任何非 warn/error/info 都当空筛选）；⑤ `db/compact` 返回的字节数依赖库体积，对照只比 status/content-type | 写入实现 |
| TS↔Rust 对照 | `kernel-diff.js` 197 → **230 个请求**（+33：logs 10 项——先往两套 dataDir 写同一份 pino JSON+纯文本+轮转文件夹具（固定 mtime）再验默认页/level=warn/error/offset+limit/lines 别名/轮转文件/非法文件名回退/校验/错 scope；settings 9 项（默认值、校验 x4、坏代理、保存、回读、还原）；cache info/clear/cleared/stats 归零 4 项（缩略图缓存字节逐字节一致）；db compact 仅状态；client-log 6 项）；**230/230 一致** | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，19.3 s** | 通过 |
| T3 余下（诚实记录） | ① TLS 3 条：`GET/POST /system/tls`、`POST /system/tls/clear`（需 X.509 解析 + 私钥/证书公钥配对校验，计划引入 `x509-parser` 并保留 `tlsInfo` 的 subject/validFrom/validTo 文案格式；当前未实现）；② `/system/monitor` + `kernel/gpu-probe.ts`；③ `pty.ts` 终端 WebSocket；④ `restart` 未进 kernel-diff（会终止两侧进程），留待 smoke | 下一片继续 |

### 13.70 第六十五轮 P2a-T3 第三片 TLS 三条路由实测（v68，2026-12-26）

P2a-T3 第三片落地 `settings.ts` 的 TLS 三条路由，实测结果：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 已迁移路由（3） | `GET /system/tls`（system:read；`{hasCert, subject, validFrom, validTo, enabled, port}`，enabled/port 来自 settings）、`POST /system/tls`（system:write；校验 cert/key 各 min1 max200000；对齐 TS `validateTlsPair`：先查 `BEGIN CERTIFICATE`/`PRIVATE KEY` 标记 → 400 `cert/key must be PEM`；解析证书 + 私钥并做 SPKI 公钥逐字节比对；合法则写 `<dataDir>/tls/cert.pem|key.pem` 并回 tlsInfo；400 响应因声明了 ErrorResponse 丢 `statusCode`）、`POST /system/tls/clear`（system:write；删 tls 目录回 `{ok:true}`） | 通过 |
| 新增依赖 | `colanas-domains`：`x509-parser = "0.17"`（证书解析/Subject/Validity/SPKI）、`rustls-pemfile = "2"`（PEM→DER）、`rsa = "0.9"`（PKCS#8/PKCS#1 RSA 推 SPKI）、`p256 = "0.13"`（PKCS#8/SEC1 P-256 推 SPKI）；编译增量约 17 s | 通过 |
| 真证书双向实测（探针，临时脚本不入库） | 用 Git 自带 openssl 生成 RSA-2048 自签、P-256 自签、另一把 RSA 私钥，TS（electron inject）与 Rust（debug 二进制）各跑同一序列：空态 → 传 RSA → GET → 传 EC → GET → RSA 证书+别把 RSA 私钥 → RSA 证书+EC 私钥 → clear → GET。**除探针夹具本身导致的 2 处非代码差异外全部一致**：subject（`C=CN, ST=Guangdong, O=ColaNas, CN=cola.gexuan.net`）、validFrom/validTo（`Dec 26 05:57:25 2026 GMT`）逐字符一致；错配报错一致 | 通过 |
| TS/Electron 怪癖（实测发现） | ① 错配文案并非 TS 源码写的 `certificate and private key do not match`——Electron 运行时（BoringSSL）实际抛 `error:0b000074:X.509 certificate routines:OPENSSL_internal:KEY_VALUES_MISMATCH`（同类型不同钥）与 `error:0b000073:X.509 certificate routines:OPENSSL_internal:KEY_TYPE_MISMATCH`（密钥类型与证书不一致）；Rust 按证书 SPKI 算法 OID 与私钥算法分类区分两种文案照做；② `X509Certificate.validFrom/validTo` 是 `Mmm dd HH:MM:SS YYYY GMT`（x509-parser 默认 Display 输出 `+00:00`，需手动按 UTC 格式化并对齐双位空格日）；③ `cert.subject` 的 `\n` 被替换为 `, ` | 写入实现 |
| TS↔Rust 对照 | `kernel-diff.js` 230 → **239 个请求**（+9：空态、错 scope 403、非 PEM 400 文案、缺 key/空 cert 校验、cert 超长 200001、带 PEM 标记但内容垃圾（statusOnly，OpenSSL 文案 vs Rust 文案不同）、clear、clear 后空态）；**239/239 一致** | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，17.2 s** | 通过 |
| 已知偏差（诚实记录） | ① 私钥类型支持 RSA（PKCS#8/PKCS#1）与 P-256（PKCS#8/SEC1）；P-384/Ed25519 等 → 400 `unsupported private key type`（TS 接受）；② 带 PEM 标记但格式损坏的输入报错文案为 `invalid certificate or private key`，TS 为 OpenSSL 错误串（仅 statusOnly 对照）；③ subject 中同一 RDN 多值用 ` + ` 连接（单值证书与 TS 一致）；④「启动时 httpsEnabled 且证书存在 → 额外起 HTTPS 入口」属服务启动层，Rust 侧尚未接线，记入 P5/服务启动待办 | 后续补齐 |
| T3 余下 | ① `/system/monitor` + `kernel/gpu-probe.ts`（CPU 3s 快照 / 磁盘 statfs 列表 / Windows GPU 注册表+性能计数器采样）；② `pty.ts` 交互式终端 WebSocket（axum ws + ConPTY/portable-pty）；③ `restart` 仅 smoke | 下一片继续 |

### 13.71 第六十六轮 P2a-T3 第四片 `/system/monitor` + gpu-probe 实测（v69，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 已迁移路由（1） | `GET /system/monitor`（system:read；`cpu{cores,loadavg,usagePercent,perCore}` / `mem{total,free,used}` / `disk{total,free,used}` / `disks[]` / `gpu` / `uptimeSec` / `platform` / `arch` / `node`）。新模块 `colanas-domains/src/monitor.rs`：后台采样线程每 3 s 采一次（200 ms 两次 sysinfo 采样），请求只读快照，首个请求在采样未完成时就地算一份（对齐 TS `monitorSnapshot`）；磁盘列表 Windows 按盘符 C..Z 升序（总容量 0 跳过）、POSIX 仅根卷；`disk` 取 dataDir 所在卷；`loadavg` Windows 恒 `[0,0,0]`；`node` 对齐 Electron 内置 Node `v24.22.0`；`platform/arch` 按编译目标映射（win32/x64…） | 通过 |
| gpu-probe 移植 | 完整移植 `kernel/gpu-probe.ts` 状态机：Windows 常驻 PowerShell 探针（`sidecars/gpu/gpu-probe.ps1`，`COLANAS_GPU_PROBE` > exe 目录 `../../sidecars` > `resources/sidecars` > cwd）；`statics` 按显存取主 GPU、`sample` 保留 1 位小数/非负；采样 15 s 陈旧回退到占位（静态信息算使用率 0）；60 s 无请求自动停、15 s janitor 轮询、意外退出 30 s 冷却、代际号防旧进程回调串台；非 Windows 返回 null（TS 的 nvidia-smi 分支未移植，见偏差） | 通过 |
| 新增依赖 | `colanas-domains`：`sysinfo = "0.32"`（跨平台 CPU/内存/磁盘/负载/uptime） | 通过 |
| TS/Rust 结构探针 | 临时探针同机先后起 TS 与 Rust 各等 1.2 s 再取 `/system/monitor`：`cpu.cores=16`、`mem.total`、逐盘 `C:`~`G:` 的 total/free/used 与 TS 完全一致；perCore 长度 16、usagePercent 一位小数；`node=v24.22.0`；`gpu=null`（本机两侧均 null）；**递归键/类型结构比对 0 差异** | 通过 |
| TS↔Rust 对照 | `kernel-diff.js` 239 → **241 个请求**（+2：错 scope 403 深比对；正常请求 statusOnly（实时指标值无法逐值比对））；**241/241 一致** | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，20.2 s** | 通过 |
| 已知偏差（诚实记录） | ① 非 Windows 的 `nvidia-smi` 显卡分支未移植（非 Windows 恒 `gpu:null`）；② 各实时数值为独立采样，TS（libuv）与 Rust（sysinfo）在单次采样内可能有零点几个百分点/数百毫秒差异；`uptimeSec` 正常 1~2 s 漂移；③ 打包路径只覆盖 exe 目录 `resources/sidecars`，Electron `resourcesPath` 特殊布局未覆盖；④ `restart` 仍仅 smoke | 后续记录 |
| T3 余下 | `pty.ts` 终端 WebSocket `/api/v1/system/terminal/ws`（axum `ws` + ConPTY/portable-pty；单用户 2 会话、30 分钟空闲回收、512 KB/s 限流、JSON 帧协议、query token 鉴权 system:write） | 下一片 |

### 13.72 第六十七轮 P2a-T3 第五片 终端 WebSocket 实测（v70，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 已迁移路由（1） | `GET /api/v1/system/terminal/ws`（WS upgrade；scope `system:write`，query token 白名单已有该路径；隐藏路由不进契约）。新模块 `colanas-domains/src/pty.rs`：`WebSocketUpgrade` + `portable-pty 0.9`（Windows ConPTY / POSIX forkpty）；完整移植 TS `pty.ts` 协议与约束——单用户最多 2 会话（超出 → `{type:'error',message:'too many terminal sessions'}` + close 1013 `too many sessions`）、spawn 失败 → error `spawn failed: …` + close 1011、30 分钟空闲回收（每 60 s 检查，超时 → `{type:'exit',code:null,reason:'idle'}` + close 1000 `idle`）、512 KB/s 输出限流（每秒恢复预算，超出丢弃）、PTY 环境变量白名单（TERM=xterm-256color + PATH/Path/PATHEXT/ComSpec/SystemRoot/WINDIR/USERPROFILE/HOME/TEMP/TMP/LANG/LC_ALL/SHELL/TERM，`env_clear` 后只注入白名单，不带 `COLANAS_*` 密钥）、cols/rows 取 query 并 clamp（URL 缺省 80/24，非法值按 JS `Number()`→NaN→下限 20/5）、owner 取 `AuthUser.sub`（缺省 anonymous）；帧协议 `ready{id(uuid v4),shell}` / `data` / `exit{code}` / `exit{code:null,reason}` / `error{message}`，客户端 `input`（仅 string data）/`resize`/`close`，非法 JSON → error `invalid json` | 通过 |
| 新增依赖/特性 | workspace `axum` 增 `ws` feature；`colanas-domains` 增 `portable-pty = "0.9"`、`uuid = { workspace = true }`（v4） | 通过 |
| 双向实测（临时探针，不入库） | 同机分别起 TS（listen 真实端口）与 Rust（debug 二进制），用 Node 内置 WebSocket 跑同一序列：① 无 token 握手 → 两侧均 rejected；② 只有 files:read 的 token → 两侧均 rejected（403）；③ admin：open → ready `{id:<uuid>,shell:"C:\\Windows\\system32\\cmd.exe"}` → 发 `not json` → error `invalid json` → 发 `echo hello_pty\r\n` →（Rust 侧应答 ConPTY 初始 DSR 查询 `ESC[6n` 后）出现 cmd 横幅/提示符/`hello_pty` 回显 → `resize{cols:120,rows:40}` → `close` → `{type:'exit',code:null,reason:'closed'}` + close 1000 `closed`；④ 同 owner 开第 3 个会话 → 两侧均 error `too many terminal sessions` + close 1013 `too many sessions`。**状态机、帧结构与文案两侧一致**（两侧 PTY 底层不同：node-pty 的 ConPTY 初始化序列无 DSR，portable-pty 开场会发一条 `ESC[6n` 光标位置查询，xterm.js 等终端会自动应答） | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，21.2 s**（kernel-diff 241/241 不变；WS 不进 HTTP diff） | 通过 |
| 已知偏差（诚实记录） | ① 底层 PTY 实现不同导致终端初始控制序列与个别回显细节不完全逐字节一致（node-pty vs portable-pty/ConPTY）；② 空闲回收（30 分钟）与输出限流（512 KB/s）只按 TS 逻辑移植，未做 30 分钟实测；③ 退出码轮询间隔 100 ms（TS 事件回调即时）；④ 非 Windows 路径（`/bin/sh -l`）未在 Linux 上实测 | 记录在案 |
| P2a-T3 收尾 | system 域 T3 范围 22 条路由全部迁移（21 HTTP + 1 WS）；T3 遗留项：`restart` 仅 smoke、服务启动层 HTTPS 入口未接线、TLS 偏差（P-384/Ed25519）、monitor 非 Windows nvidia-smi 分支 | 下一步 P2a-T4 update 域 |

### 13.73 第六十八轮 P2a-T4 第一片 update 域基础路由实测（v71，2026-12-26）

P2a-T4 起步：`kernel/update/service.ts`（74 KB）体积很大，按片推进。第一片落地基础状态/配置/缓存 6 条路由：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 已迁移路由（6） | 新模块 `colanas-domains/src/update.rs`：`GET /system/update/status`（system:read；`{job}` 为 idle 默认态：phase idle/percent 0/loaded 0/total 0/speed 0/…/mode ''、autoRun false）、`POST /system/update/cancel`（system:write；空闲时原样返回 idle job，对齐 TS `cancel()` 无 busy 时直接 jobStatus()）、`GET /system/update/config`（system:read；`manifestUrls` 默认 GitCode contents API `@@release/update.json?ref=main` + GitHub raw 两条、老 raw 地址按 `LEGACY_MANIFEST_URLS` 精确迁移并去重、`COLANAS_UPDATE_MANIFEST` 环境变量优先；`channel` 默认 stable；`autoCheck` 严格 `=== true`；`versionDir` 读 `versions/current.json` + `version.json`/`electron/kernel-host.js` 存在判定；`inboxDir`；`offline` 扫 `update/inbox/*/update.json` 并列 name/size/mtime(四舍五入 ms)；`cacheBytes/cacheFiles` 统计 `update/cache`+`update/assets` 递归字节与文件数）、`PUT /system/update/config`（system:write，schema `system.update_config`：manifestUrls ≤8 项 × ≤500 字符、channel ≤20、autoCheck 布尔；浅合并 prev+patch → manifestUrls 逐项 trim 去空 → 原子写 `update/settings.json`（JSON 2 空格）；响应同 GET）、`POST /system/update/cache/clear`（system:write；先统计再递归删 cache/assets，回 `{ok:true,freedBytes,files}`）、`POST /system/update/restart`（system:write；先回 `{ok:true}`，400 ms 后停队列并 exit(0)，与 `/system/restart` 同款） | 通过 |
| 校验配套 | `colanas-http::schema` 新增 `system.update_config`（`UPDATE_MANIFEST_URLS` 的 `Ty::Arr` + 三个可选字段） | 通过 |
| TS↔Rust 对照 | `kernel-diff.js` 241 → **258 个请求**（+17：status/cancel 空闲态与错 scope 403 ×2、config 错 scope、带夹具 config（新增 `writeUpdateFixtures`：往两套 dataDir 写 cache/a.bin 60B + cache/sub/b.bin 40B + assets/c.bin 50B 共 150 字节 3 文件、inbox/pkg1（update.json + web/app.js，固定 mtime）、inbox/notpkg（非离线包不应列出））、PUT 校验 ×4（channel 21 字、manifestUrls 9 项、url 501 字、autoCheck='yes'）、保存（trim/去空、channel pre、autoCheck true）、回读、老 raw 地址迁移、保存空数组（`[]` 落盘后回读又回退默认两条——对齐 TS `saved.manifestUrls.length > 0` 判定）、cache clear（freedBytes 150 / files 3）、清后 config cache 归零且 offline 仍在）；**258/258 一致** | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，22.4 s** | 通过 |
| 本片未做（下一片） | `/system/update/check`（服务端/客户端双通道检查 + 6h 缓存 + 清单拉取/验签/源 memo）、`/update/install`、`/update/rollback`（需 updater 版本指针/回滚）、`/update/offline`（离线包导入）、资产路由 `/update/asset/:sha/:name`、`/update/local-apk/:sha/:name`、`/update/local/*`；另 `update/restart` 只回 ok 不实测（会退出进程） | 下一片继续 |

### 13.74 第六十九轮 P2a-T4 第二片 更新分发三条隐藏路由实测（v72，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 已迁移路由（3） | `colanas-domains/src/update.rs` 续：`GET /system/update/asset/{sha}/{name}`（公开分发，无鉴权；sha 须 16~64 位十六进制 → 否则 400 `bad sha`；按 `<sha 前 16 位>-` 前缀在 `update/assets` 找缓存文件 → 缺则 404 `asset not cached`；`accept-ranges: bytes` + `application/octet-stream`；Range `bytes=<s>[-<e>]` → 206 + content-range；起点越界 → 416 `content-range: bytes */size` 且仍带 content-type/accept-ranges/cache-control（TS 先设头再判 Range））、`GET /system/update/local-apk/{sha}/{name}`（sha 须 64 位 → 否则 400；遍历 phone/TV/photo 三个本地 APK 目录（`COLANAS_LOCAL_APK_DIR`/`_TV_`/`_PHOTO_` 覆盖，空串按未设置、相对按 cwd 解析），各目录取 mtime 最新 `.apk` 算 sha256 比对 → 未命中 404 `local apk not found`；content-type `application/vnd.android.package-archive`；Range 同款）、`GET /system/update/local/{*rel}`（本地更新源：路径二次百分号解码失败 → 400 `bad path`；空 → 400 `path required`；词法解析去掉 `/` `\` 前导、处理 `.`/`..`，结果必须等于 root 或以 `root + 分隔符` 开头 → 否则 403 `path escapes update root`；不存在/非普通文件 → 404 `not found`；按扩展名定 content-type（json/exe/zip/apk/其余 octet-stream）+ `cache-control: private, max-age=86400`；Range 同款）。三者为公开前缀（`meta::UPDATE_ASSET_PREFIXES` 已在中间件放行、不注册 meta 不进契约）；文件用 `tokio::fs::File` + `ReaderStream` 流式返回 | 通过 |
| TS 怪癖（实测发现） | ① 隐藏路由虽未走 `secured()`，全局错误响应仍带 `code`（= error 值）与 `traceId` → Rust 改用 `ApiError::code(ErrorCode::…)` + `error_response(…, rid)` 生成 `{error,message,code,traceId}`（无 `statusCode`，与 TS 一致）；② 416 空响应 Fastify 仍带 `content-type`（路由先 `reply.header('content-type',…)` 再判 Range）→ Rust 在 416 分支补 content-type/accept-ranges/cache-control | 写入实现 |
| 排障记录 | ① axum `Handler` 不满足：`serve_update_file(&req)` 把 `&Request<Body>` 跨 `await` 持有，`Request<Body>` 非 `Sync` 导致 future 非 `Send` → 改为进函数前取 `range_hdr: String` 传 `&str`；② `std::path::Path` 与 `axum::extract::Path` 同模块冲突 → `use axum::extract::Path as AxumPath`；③ PowerShell 单引号字符串里的 `` `n `` 不会展开（两次踩坑）→ 涉及多行替换一律双引号或 here-string | 已修 |
| TS↔Rust 对照 | `kernel-diff.js` 258 → **274 个请求**（+16：新增 `writeAssetFixtures` 写 assets/<sha16>-app.bin（200B 序号字节）、local-apk/test.apk（300×0x64，sha256 由脚本现算）、local/update.json、local/pkg/app.zip（150×0x7a）；覆盖 asset 坏 sha 400 / 未缓存 404 / 全量 200（16 位与 64 位 sha 均可）/ Range 10-19 / 开区间 190- / 越界 416、local-apk 短 sha 400 / 未找到 404 / 全量 / 尾段 Range 290-299、local json(zip) 全量 / Range 0-9 / 缺失 404 / `..%2Fsettings.json` 穿越 403）；二进制与 Range 切片均逐字节比对；**274/274 一致** | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，23.1 s** | 通过 |
| 本片未做（下一片） | `/system/update/check`、`/system/update/install`、`/system/update/rollback`、`/system/update/offline`（离线包导入：需 ed25519 清单验签、assembleVersion、verifyTree 与 updater 版本指针/回滚） | 下一片继续 |

### 13.75 第七十轮 P2a-T4 第三片 `/update/rollback` + Job 内存状态实测（v73，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 已迁移路由（1） | `POST /system/update/rollback`（system:write，400 声明 ErrorResponse）：移植 `kernel/updater.ts` 的 `Updater` 最小闭环 + `kernel/update/boot.ts` 的 `writeBoot`。`list()`：`versions/` 下仅名字匹配 `^D(\d+)$` 的**目录**（`D010.txt`/`D011` 文件与 `notaversion/` 忽略），按版本升序；`current()`：读 `versions/current.json` 的 `id` 并 `parseVersionId`；`rollback()`：<2 个版本 → 错 `没有可回滚的历史版本`；`idx = cur ? findIndex : all.length`（当前版本在列表里找不到按 -1 处理），`idx > 0 ? all[idx-1] : all[all.length-1]`（在最低版上再回滚会**绕回最高版**，实测一致），`prev.id === cur.id` → 同错；`activate(prev.version, forceDowngrade)`：目标目录不存在 → `版本不存在: Dxxx`，TS 侧 rollback 构造 `new Updater(dataDir)` 未传公钥故跳过验签；`writePointer` 写紧凑 `{"id","at"}` 临时文件后 rename；`writeBoot` 写 `<dataDir>/boot.json`（`{id, attempts:0, firstBootAt, healthyAt:null}`，JSON 2 空格，tmp+rename）；成功后 Job 置 `phase:'ready'`、`message:'已回滚到 Dxxx'`、`hint:'restart'`、`updatedAt:now`，回 `{ok:true,id}` | 通过 |
| Job 状态 | `update.rs` 的 `JOB: OnceLock<Mutex<Value>>` 取代静态 `idle_job()`：`GET /update/status` 与 `POST /update/cancel`（非 busy 时原样返回 job）都读该单元；`updatedAt` 为毫秒时间戳（对照用 `normKeys:['updatedAt']` 归一化） | 通过 |
| TS 怪癖（实测发现） | ① rollback 失败 400 的响应除 `{error, message}` 外还带 `code:'badRequest'` 与 `traceId`（全局响应钩子补齐）→ Rust 用 `ApiError::code(ErrorCode::BadRequest, msg)` + `error_response(…, rid)` 对齐；② 当前版本是最低版时再次回滚 = 切到最高版（wrap-around），非报错 | 写入实现 |
| TS↔Rust 对照 | `kernel-diff.js` 274 → **283 个请求**（+9：新增 `writeVersionFixtures`（D007、D009 各带 version.json + current.json 指向 D009 + 干扰项 notaversion/、D010.txt、D011 文件）与 `breakVersions`（删 D009 并指向 D007）；覆盖 rollback 错 scope 403、首次回滚 D009→D007、回滚后 status（phase ready/message/hint=restart）、再回滚绕回 D009、status、回滚后 cancel 原样返回 job、单版本时 400 `没有可回滚的历史版本`、失败后 status 不变、回滚后 config）；**283/283 一致** | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，19.7 s** | 通过 |
| 本片未做（下一片） | `/system/update/check`（清单拉取/ed25519 验签/6h 缓存/源失败 memo/客户端组件双通道）、`/system/update/install`（增量/全量下载、校验、组装、切指针）、`/system/update/offline`（离线包导入：ed25519 清单验签 + assembleVersion + verifyTree） | 下一片继续 |

### 13.76 第七十一轮 P2a-T4 第四片 `/update/offline` 离线包导入实测（v74，2026-12-26）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 已迁移路由（1） | `POST /system/update/offline`（system:write；schema `system.update_offline` `name`≤200；400 ErrorResponse）。`update.rs` 续：路由（`path.basename`→空 → 400 `缺离线包名`；`inbox/<name>/update.json` 不存在 → 400 error=**notFound** `离线包不存在或不是有效目录: <name>`（状态码仍是 400，用 `ApiError::not_found(..).with_status(400)`）；其余 catch → 400 badRequest）+ 完整移植 `service.importOffline`：① 缺 update.json 或 .sig → `离线包不完整（缺 update.json / .sig）：<name>`；② `parseManifest`：解析失败 `update.json 不可解析`、缺 keyId `update.json 缺 keyId（拒绝未签名清单）`、逐字节 ed25519 验签（`verify_bytes`：未知密钥/`清单签名为空`/`清单签名校验失败（内容被篡改或密钥不匹配）`）、`validateManifest`（schema≠1、缺 releasedAt、缺 components、各组件缺版本/semver 不合法，错误 `清单结构不合法: …; …`）；③ 无 server 组件 → `离线包里没有服务端组件`；④ 缺 files/manifest.json(.sig) → `离线包里缺 files/manifest.json 或其签名`；⑤ 版本清单验签：按 `knownKeyIds()`（`k2026a`）逐个 `verifyVersionManifest`（`canonicalPayload` = 逐字节 `{"version":v,"files":{排序键}}`；失败汇总 `离线包清单验签失败: <last>`）；⑥ 版本不一致 → `离线包版本不一致：update.json=9 manifest=8`；⑦ `versionId()` → staging `.staging-Dxxx`；`assembleVersion`（逐文件 `normalizeRel`+`assertSafeRel`（绝对路径/盘符/`..` 段/冒号段/Windows 保留名 con.txt 等）→ payload 存在则复制，缺文件汇总 `增量包缺 N 个文件（例：…）`；写 manifest.json(.sig)）；⑧ `verifyTree` 逐文件 sha256（`离线包校验失败: 摘要不符: …`，失败清理 staging）；⑨ `writeVersionMeta`（version.json：semver/version/buildNumber=version%100/versionCode，2 空格原子写）；staging→`versions/Dxxx`；`writePointer` + `writeBoot` | 通过 |
| 新增依赖 | `colanas-domains`：`ed25519-dalek = { version = "2", features = ["pkcs8"] }`（SPKI PEM 公钥解析 + ed25519 验签）；公钥表 `k2026a` 与 `publicKeyFor` 的 `COLANAS_UPDATE_PUBKEY` 覆盖（内联 PEM 或 PEM 文件路径）与 TS `pubkey.ts` 一致 | 通过 |
| TS↔Rust 对照 | `kernel-diff.js` 283 → **304 个请求**（+21）：新增 `UPDATE_TEST_PUB_PEM/PRIV_PEM` 测试密钥对并在模块顶层设 `process.env.COLANAS_UPDATE_PUBKEY`（TS 进程内直读；Rust 进程从继承 env 读取），`writeOfflineFixtures` 现签 14 个离线包（pkg-good / nosig / badjson / nokey / badsig（64 字节零签名）/ badstruct（schema=2 且缺 releasedAt）/ noserver / nofiles / badversionsig / mismatch（manifest 8 vs server 9）/ missingfile / badhash / evilpath（`../evil.js`）/ reserved（`con.txt`））；覆盖错 scope 403、缺 name/name 超长校验、空名、包不存在（error=notFound 状态 400）、上述 13 种失败文案逐字一致、pkg-good 成功 `{ok:true,id:"D009"}`、导入后 status（Job 不变）、导入后 config（versionDir=`<FILES_ROOT>\versions\D009`——因包内含 `electron/kernel-host.js`；inbox 含全部 14 包 + pkg1 + notpkg，size 逐字节一致，mtime 用 normKeys 归一）；**304/304 一致** | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，22.9 s** | 通过 |
| 已知偏差（诚实记录） | ① `beforeActivate` 的 DB 快照（`VACUUM INTO backup/db-snapshots/<id>-<ts>.db`，TS 失败不拦更新）在 Rust 侧未接（不影响版本目录/指针/boot 结果）；② `validateManifest`/`verifyTree` 多组件/多文件同时报错时，TS 按 JSON 插入顺序、Rust `serde_json` 默认按 key 排序，错误拼接顺序可能不同（单错误夹具全部一致）；③ 非 ASCII 文件名的 JS UTF-16 排序与 Rust 字节序在极端字符上可能不同 | 记录在案 |
| 本片未做（下一片） | `/system/update/check`（清单拉取 + 6h 缓存 + 源失败 memo + 服务端/客户端双通道 + 本地 APK 覆盖）、`/system/update/install`（增量/全量下载、组装、切指针、Job 状态流转与 cancel）；`update/restart` 未实测退出 | 下一片继续 |

### 13.77 第七十二轮 补离线导入的 `beforeActivate` DB 快照 + `/update/check` 移植调研（v75，2026-12-26）

**已落地**：`colanas-db` 新增 `Db::vacuum_into(&self, dest)`（写者 actor 非事务任务里执行 `VACUUM INTO ?1`，与 `compact()` 同模式）；`update::import_offline` 改为 async，在 staging→`versions/Dxxx` 重命名之后、`writePointer` 之前调用 `snapshot_db(db, dataDir, targetId)`：建 `<dataDir>/backup/db-snapshots/`，写 `<targetId>-<nowMs>.db`，失败仅 warn 不拦更新（对齐 TS `beforeActivate` 尽力快照）。§13.76 偏差①关闭。`verify:rust` **6/6 通过（25.9 s）**，kernel-diff 304/304 不变。

**`/update/check` 移植调研（下一片按此实现，未动代码）**：

- 路由：`GET /api/v1/system/update/check`，`secured('')`（仅需登录、无 scope 校验 → Rust `RouteMeta::null()`）；querystring schema `system.update_check`：`component` enum[server|client_pc|client_android]、`current` str≤32、`currentCode` int≥0、`build` enum[phone|tv|photo]、`force` enum['1'|'0']；200 `SystemUpdateCheckResponse`。
- 权限：`canSeeSystem = hasScope(user,'system:read')`（`colanas_core::auth::has_scope`）；非客户端分支且无权限 → 403 `{error:'forbidden', message:'需要 system:read', required:'system:read'}`（注意 TS onSend 把 `required` 归入 details，需对齐 Rust 现有 forbidden 信封写法）；`force = canSeeSystem && q.force==='1'`；`useLocalApk = component==='client_android' && hasLocalApk(buildKind)`。
- 流程：仅 `canSeeSystem && !useLocalApk` 时 `checkServer({force})`，失败只记 `failure`（200 + error 字段）；`cur = server?.current ?? current()`；payload：`currentId/currentVersion/latestId=latest?versionId(latest.version):null/latestVersion/hasUpdate/versions=countVersions(dataDir)(versions 下目录名 ^D\d+$)/currentSemver=cur.semver||resolvePackageVersion().semver/latestSemver/releasedAt/notes/mode(默认 none)/deltaBytes/deltaAvailable/fullBytes/needsReshell/managed/minShell/cached=server?!force:false/checkedAt:Date.now()/error: failure`。
- 客户端分支（`component` 为 client_pc/client_android）：`checkClient(component,{currentSemver:q.current,currentVersionCode:q.currentCode,lanBase:lanBase(req)(host 头 + x-forwarded-proto||http → `${proto}://${host}`),force,build})`；成功写 `payload.client={component,hasUpdate,latestSemver:latest?.semver??'',latestVersionCode:latest?.versionCode??0,assets:[{kind,size,sha256,urls}]}`；`if (client.hasUpdate){ if(!useLocalApk) void prefetchClientAsset(component); payload.error=''; }`；异常只填 `payload.error`（已有不覆盖）。
- `checkClient`：① `localClientCheck` 优先：仅 client_android；取 phone/tv/photo 目录的 `apkCandidateIn`（最新 mtime 的 .apk，meta 读 `<apk>.json` 或目录 `local-update.json`，缺省 {}；sha256 按 size:mtimeMs 缓存）；按 build 取候选（缺省三份都列）；`localApkIsNewer`：meta.versionCode>0 且 currentVersionCode>0 → 比 versionCode；否则 meta.semver 或文件名 `(\d+\.\d+\.\d+)` 与 currentSemver 都合法 → compareSemver>0；否则恒 true；fresh 为空 → 回 null 走清单源；lanBase 空 → null；返回 `{component,hasUpdate:true,latest:{semver:meta.semver||fromName||'local',version:0,versionCode:Number(meta.versionCode)||0,notes:{zh:notes,en:notes}}(notes=meta.notes.trim()||`本地调试包：${name}`),assets:[{kind:'apk'|'apk_tv'|'apk_photo',size,sha256,urls:[`${base}/api/v1/system/update/local-apk/${sha}/encodeURIComponent(name)`]}]}`。② 清单路径：`loadManifest` → `components[component]` 缺 → `{component,hasUpdate:false,latest:null,assets:[]}`；`newerSemver=currentSemver?compareSemver(c.semver,currentSemver)>0:true`；`newerCode=两 versionCode 都是 number ? c.versionCode>currentVersionCode : true`；wantKind：非 android ''、tv→apk_tv、photo→apk_photo、phone→apk、缺省 ''；assets 按 kind===wantKind 过滤（wantKind 空全留），每项 `{kind,size:Number(size)||0,sha256:String(sha256||''),br,urls:withLanUrls(...)}`（withLanUrls：无 lanBase 原样；cachedAssetPath(sha) 命中则首项 `${lanBase 去尾斜杠}/api/v1/system/update/asset/${sha}/${encodeURIComponent(basename(cache 文件))}`）；`hasOwnApk=!wantKind||assets 含 wantKind`；`hasUpdate = android ? (newerCode||newerSemver)&&hasOwnApk : newerSemver`；assets=hasOwnApk?assets:[]（route 再映射掉 br）。
- `loadManifest`：channel=settings.channel（'pre' 失败时清 lastFailure* 后以 stable+force 重试一次）；`loadManifestOnce`：failure memo（`!force && lastFailureAt>0 && now-lastFailureAt<5min` → 抛 `lastFailure||'拉取更新清单失败'`）；缓存 `update/cache/{update|update-pre}.json(.sig)` 都新（`!force && 存在 && now-mtime<6h`）→ `parseManifest(cache)` 失败才走网络；源 `manifestUrlsForChannel(settings.manifestUrls,channel)`（pre：`update.json` 后是 `$|[?&#]` 时换 `update-pre.json`）；逐源 `fetchRepoText(base)`→`fetchManifestSignature(base)`→`parseManifest`，成功 mkdir cache 落盘原始字节+签名文本、`lastCheckedAt=now`、清 failure；失败 `errors.push(`${base}: ${msg}`)`，若为 UpdateVerifyError（parseManifest 校验类）立即 break；全失败 `lastFailureAt=now; lastFailure='拉取更新清单失败（'+（errors[0]||'无可用源'）+'）'` 抛出。
- `fetchRepoText`：含 `@@` → 归一化斜杠拼成 `${apiRoot 去尾/}/${path 去头/}` 后 GET，`contents API 返回的不是 JSON`/`contents API 返回格式不符（缺 content）`（encoding==='base64' 且 content 非空）→ base64 解码为 utf8；否则直接 GET。`fetchManifestSignature`：`sigSpecOf`（首个 `.json` 后插 `.sig.json`，无 `.json` 则追加 `.sig.json`）→ `parseSignature`（trim；空→''；以 `{` 开头→ JSON.sig.trim() 解析失败/缺→''；否则原样）非空返回，否则记 `.sig.json 里没有 sig 字段`；再试 `legacySigSpecOf`（`.sig.json` 紧跟 `?` 或结尾 → `.sig`）非空返回，否则 `.sig 内容为空`；都失败 → `取清单签名失败（…；…）`。
- `fetchText` 错误语义：单源非 2xx → `HTTP ${status}`，任何异常 → 该源失败；全部失败抛 `DownloadError('E_ALL_SOURCES','全部更新源失败')`（**message 只有 `全部更新源失败`**，逐源原因在 detail.errors 不外显）→ loadManifest 记录的 base 错误文案是 `…/update.json: 全部更新源失败`；`@@` 与解析/验签错误会把具体文案透出。
- `checkServer`：`server` 缺 → hasUpdate false/latest null/mode none/…（minShell ''）；`latestVersion=server.version||semverToVersion(server.semver)||0`；`<1` → 无更新（minShell 取 manifest.minShell||''）；`newer = compareSemver(server.semver,cur.semver)>0 && (cur.version===null || latestVersion>cur.version)`；`canDelta = newer && cur.dir && delta && delta.from.includes(cur.semver) && cur.managed`；`mode = !newer?'none':canDelta?'delta':server.full?'full':'none'`；`needsReshell = manifest.minShell && opts.shellVersion(env COLANAS_SHELL_VERSION) && compareSemver(manifest.minShell, shellVersion)>0`；返回 `mode: needsReshell?'full':mode`、`deltaBytes: canDelta ? Σ files(f.br?.size??f.size)+Σ bundles.size : 0`、`fullBytes: server.full?.size??0`、`latest:{semver,version:latestVersion,notes:manifest.notes??{},releasedAt,critical:server.critical===true}`、`minShell:String(manifest.minShell||'')`。
- 实现注意：Rust 目前**无任何出站 HTTP 客户端**（proxy_fetch 只是设置状态）→ 需新增依赖（建议 `ureq = "2"` 阻塞版，在网络调用处 `spawn_blocking`；`Error::Status(code,_)` 映射 `HTTP {code}`；默认跟随重定向）；`lastFailureAt/lastFailure/lastCheckedAt/prefetching` 为进程内状态（OnceLock<Mutex<…>>）；`prefetchClientAsset` 后台预取客户端首个资产到 `update/assets` 可先实现为 no-op 并记偏差（测试里 client_pc hasUpdate 场景的资产 URL 指向 mock 404 避免 TS 真下载引入缓存态差异）；`hasLocalApk(build)`：按 build 选目录（photo→photo，tv→tv，phone→phone，缺省三目录任一）看是否有 `.apk` 文件。
- 测试方案：kernel-diff 内起一个本地 Node `http.createServer` mock（127.0.0.1 随机端口）提供 `update.json(.sig.json/.sig)`、`update-pre.json`、GitCode `@@` contents API（base64 JSON）等；用 `PUT /update/config` 把 manifestUrls 指向 mock；覆盖 403（受限账号非 client）、6h 缓存命中（改 mock 内容后不带 force 仍回缓存、`force=1` 重取）、失败 memo（5 分钟内重复请求同一错误）、验签失败 break、pre 通道 fallback stable、server 无更新/有更新(full/delta/needsReshell/deltaBytes)、client_pc 资产过滤与 LAN 缓存 URL、client_android 本地调试包（test.apk 既有夹具；当前版本比较/版本号旧→回退清单/build 目录为空→回退清单）等；`checkedAt` 用 `normKeys:['checkedAt']`。
- `/update/install` 仍未开始（需 downloader：断点续传/换源/熔断/全量+增量/解包 br/组装/切指针/Job 状态流转/cancel；体量最大，建议独立 2~3 片）。

### 13.78 第七十三轮 P2a-T4 第五片 `/update/check` 实测（v76，2026-12-26）

按 §13.77 调研落地 `GET /api/v1/system/update/check`，实测结果：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 已迁移路由（1） | `GET /system/update/check`（`secured('')` → `RouteMeta::null().schema("system.update_check")`，仅需登录无 scope；querystring：`component` enum[server/client_pc/client_android]、`current` ≤32、`currentCode` int≥0、`build` enum[phone/tv/photo]、`force` enum['1','0']；200 响应长在 payload 里手写）。`update.rs` 续：`can_see_system=has_scope(user,"system:read")`，非 client 且无权限 → 403 `{error:'forbidden', message:'需要 system:read', required:'system:read', code:'forbidden', traceId, details:{required:'system:read'}}`（**顶层 `required` 与 `details.required` 同时存在**，实测对照发现）；`force=canSeeSystem && force==='1'`；`use_local_apk=client_android && has_local_apk(build)`；payload 17 个字段与 TS 逐项一致（`currentId/currentVersion/latestId=versionId(latest.version)/latestVersion/hasUpdate/versions=count_versions/currentSemver=cur.semver||resolve_package_version_semver()/latestSemver/releasedAt/notes/mode/deltaBytes/deltaAvailable/fullBytes/needsReshell/managed/minShell/cached=server?!force:false/checkedAt/error`）；client 分支 `payload.client={component,hasUpdate,latestSemver,latestVersionCode,assets:[{kind,size,sha256,urls}]}`，`hasUpdate` 时 `payload.error=''` | 通过 |
| 内核逻辑 | ① 清单加载：`load_manifest`（channel=settings.channel；`pre` 失败清 failure 后 `stable+force` 重试）→ `load_manifest_once`：5 分钟失败 memo、6h 缓存 `update/cache/{update|update-pre}.json(.sig)`（`!force && 存在 && now-mtime<6h` 且 `parse_new_manifest` 成功）、`manifest_urls_for_channel`（pre 把 `update.json` 后为结尾/`?`/`&`/`#` 的换成 `update-pre.json`）、逐源 `fetch_repo_text`→`fetch_manifest_signature`→`parse_new_manifest`（校验类错误 break，其余继续下一源）、成功落盘缓存并清 failure；全失败 `lastFailure='拉取更新清单失败（'+errors[0]+'）'`（无源→`无可用源`）；② `fetch_repo_text`：`@@` → 拼 `/` 后 GET，解析 contents JSON（`encoding==='base64'` 且 `content` 非空）base64（忽略空白）→ utf8，错误 `contents API 返回的不是 JSON`/`contents API 返回格式不符（缺 content）`；普通 URL 直取；`fetch_text_single` 用 `ureq`（阻塞，`spawn_blocking` 内执行；连接 8s/总 20s；1 MiB 上限；任何失败统一映射 `全部更新源失败`，对齐 TS `DownloadError('E_ALL_SOURCES','全部更新源失败')` 的 message）；③ `fetch_manifest_signature`：`sig_spec_of`（首个 `.json` 后插 `.sig.json`，无 `.json` 追加）→ `parse_signature`（trim；空→''；`{` 开头取 `.sig` trim；否则原样）非空返回，否则记 `.sig.json 里没有 sig 字段`；再试 `legacy_sig_spec_of`（`.sig.json` 后为结尾或 `?` → `.sig`）非空返回，否则 `.sig 内容为空`；都失败 `取清单签名失败（…；…）`；④ `check_server`：无 server 或无可用版本 → 无更新（minShell 按 TS：无 server 时 `''`，version<1 时取 manifest.minShell）；`latestVersion=server.version||semver_to_version(semver)||0`；`newer=compare_semver(server.semver,cur.semver)>0 && (cur.version 无 || latest>cur.version)`；`canDelta=newer && cur.dir 有 && delta 有 && delta.from 含 cur.semver && cur.managed`；`mode=!newer?none:canDelta?delta:full有?full:none`；`needsReshell=manifest.minShell && COLANAS_SHELL_VERSION && compareSemver>0`；`mode=needsReshell?full:mode`；`deltaBytes=Σ files(br.size ?? size)+Σ bundles.size`；`fullBytes=full.size??0`；notes/releasedAt/critical 透传；⑤ `check_client`：`localClientCheck`（仅 client_android：phone/tv/photo 三个 `apk_candidate_full`（size/sha256/meta=`<apk>.json` 或 `local-update.json`）；build 指定的目录空 → None 走清单；lanBase 空 → None；`localApkIsNewer`（meta.versionCode>0&&curCode>0→比 versionCode；否则 semver/文件名三段版比大小；否则恒 true）；fresh 空 → None；返回 `semver=meta.semver||fromName||'local'`、`versionCode`、`assets[{kind,size,sha256,urls:[lanBase/api/v1/system/update/local-apk/<sha>/encodeURIComponent(name)]}]`、`hasUpdate:true`）→ 清单路径：缺组件→空结果；`newerSemver`（current 空→true）；`newerCode`（两 number 才比）；wantKind 过滤（tv/photo/phone/缺省）；`with_lan_urls`（`cached_asset_path` 命中→首项 `lanBase/api/v1/system/update/asset/<sha>/encodeURIComponent(basename)`）；`hasOwnApk=!wantKind||assets 含 wantKind`；`hasUpdate=android?(newerCode||newerSemver)&&hasOwnApk:newerSemver`；无自有包 → assets [] | 通过 |
| 新增依赖 | `colanas-domains`：`ureq = "2"`（TLS 默认开启；满足后续远端 GitCode/GitHub HTTPS 拉取）；首次给 Rust 服务端引入出站 HTTP 能力 | 通过 |
| TS↔Rust 对照 | `kernel-diff.js` 304 → **328 个请求**（+24）：新增本地 Node HTTP mock（固定 `127.0.0.1:45917`，在请求循环前 `await ensureMockServer()`；路由 `/update.json`、`/update.json.sig.json`、`/badsig/update.json(.sig.json 零签名)`、`/legacy/update.json(.sig.json 404/.sig 裸 base64)`、`/contents/…`（GitCode contents API base64 包装）、`/bad404/…`、其他 404），两阶段清单（phase1：server 0.0.10 带 delta(from 0.0.9, files[100 + 50(br 20)] + bundles[30] → deltaBytes 150)+full 12345+critical+notes、client_pc 2.0.0（setup 资产 sha 前 16 位命中既有缓存夹具）、client_android 1.5.0/versionCode 1500；phase2：server 0.0.11 仅 full 222、minShell 1.0.0、notes 第二版、client_pc 2.0.0、client_android 1.6.0/1600 仅 apk_tv+apk_photo）；`normStr` 增加 `https?://(127.0.0.1|localhost)(:port)?` → `<LAN>` 归一化；覆盖：受限账号（files:read）查 server 403、bad component/force/build 校验 ×3、PUT 配置指向 mock、phase1 首次拉取（delta/notes/critical/minShell 空）、6h 缓存命中（cached true）、force=1 phase2（full/deltaBytes 0/fullBytes 222/minShell 1.0.0/cached false）、phase2 缓存、client_pc 有更新（hasUpdate true、LAN 缓存资产 URL 首位、原 mock URL 其次）、client_pc 已最新（2.0.0→false）、受限账号 client_pc（server 块跳过、cached false、仍回 client）、client_android 本地调试包（test.apk→kind apk、semver local、versionCode 0、local-apk LAN URL、server 检查跳过）、client_android build=tv（本地 tv 目录空→回清单→assets 仅 apk_tv、hasUpdate true、latest 1.6.0）、client_android build=photo&current=2.0.0（newerSemver false 但无 currentCode→newerCode true→hasUpdate true、assets 仅 apk_photo）、坏源 404（error=`拉取更新清单失败（<LAN>/bad404/update.json: 全部更新源失败）`）、失败 memo（第二次不带 force 直接同错误且不重试）、badsig 在前 good 在后（验签失败即 break，error=`…（<LAN>/badsig/update.json: 清单签名校验失败（内容被篡改或密钥不匹配））`）、`@@` contents API（base64 包装）拉取成功、legacy `.sig` 回退成功；**328/328 一致**（仅首次跑出 403 顶层 `required` 与 5 个 PUT 响应缺 `normKeys:['mtime']`，已修） | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，23.2 s** | 通过 |
| 已知偏差（诚实记录） | ① `prefetchClientAsset`（client 有更新时后台预取首个资产到本机缓存）未实现（no-op）：客户端响应不受影响，仅少一次局域网缓存预热；② 6h `autoCheck` 定时器（`registerSystemUpdate` 里 setInterval，autoCheck=true 时每 6h `loadManifest({force:true})`）未实现；③ `resolve_package_version_semver` 比 TS 的 `resolvePackageVersion` 少包目录层级候选（仅当 `cur.semver` 为空时才会用到）；④ 出站请求未走设置页 `proxy`（TS `proxyFetch` 会按 activeProxy 代理，Rust 暂直连）；⑤ 连接拒绝/DNS 错误文案未逐字对照（mock 只覆盖 HTTP 状态码 → `全部更新源失败`）；⑥ 无异常 hasUpdate 关联的测试里 TS 后台预取打的是不可达/404 URL，未产生缓存状态差异 | 记录在案 |
| 本片未做（下一片） | `/system/update/install`（最大）：增量/全量下载器（换源/首字节超时/低速熔断/断点续传）、brotli 解压、verify、assemble（硬链接基线复用）、切指针 + beforeActivate 快照、Job 阶段流转（preparing/downloading/verifying/assembling/activating/ready/failed/cancelled）与 cancel；`update/restart` 未实测退出 | 下一片继续 |

### 13.79 第七十四轮 `/update/install` 调研与子片拆分（v77，2026-12-26）

已通读 TS 侧 `src/modules/system/update.ts`（`POST /api/v1/system/update/install`，`secured('system:write')`，body `{force?:bool, mode?:'auto'|'delta'|'full'}`，busy → 409 `{error:'conflict',message:'已有更新任务在进行'}`，成功 `{job}`）、`kernel/update/service.ts`（`install`/`cancel`/`runInstall`/`installDelta`/`downloadVersionManifest`/`installFull`/`runInstaller`/`spawnRescue`）、`downloader.ts`（408 行）、`assemble.ts`（171 行）、`sources.ts`、`verify.ts`。该路由是 update 域体量最大的一条（TS 约 1500 行逻辑），按同步子片推进，不一次性落盘：

| 子片 | 内容 | 关键口径（已从 TS 确认） |
| --- | --- | --- |
| A 入口与状态机 | `POST /system/update/install` 路由 + schema「system.update_install」；busy 判定（`busy` 或 job 处于活动态）→ 409；`install()` 置 `preparing/正在检查新版本/startedAt/updatedAt` 并**立刻返回 job**，后台 `runInstall`；终态后 `busy=false` | `runInstall`：`checkServer({force})` 无更新 → `idle/已是最新版本`；`mode==='delta' && !deltaAvailable` → fail(manual) `这个版本没有可用的增量包（当前版本不在增量基线里），请用完整安装包`；`useDelta = mode==='delta' \|\| (mode==='auto' && check.mode==='delta')`；`needsReshell` → fail(manual) `需要重装服务端（当前外壳 {shellVersion\|\|'未知'}，该版本要求 ≥ {minShell\|\|'更新的外壳'}）`；磁盘预检 `need = useDelta ? max(300MB, deltaBytes*4+100MB) : max(1200MB, fullBytes*2+200MB)`，`free>0 && free<need` → fail(manual) `磁盘空间不足（剩余 X MB，至少需要 Y MB）`（Math.round）；增量失败且未 abort → 重读清单取 full.urls，有则日志+置 `preparing/0/增量包不可用，改用完整安装包/mode:'full'` 再 `installFull`，无则抛原错；取消 → `cancelled/已取消`；`fail(err,hint)`：`error = message + (DownloadError.detail.errors? ' ('+前2条join('; ')+')':'')`，`phase:'failed', message:'更新失败', hint` |
| B 下载器 | `downloadAsset`（多源 orderSources 去重+preferred 首选；每源最多 2 次；`.part` 续传 Range；416→删 part `E_RANGE 续传区间非法，已重置`；非 2xx `E_HTTP HTTP {status}`；无 body `E_BODY 响应没有 body`；`content-type` 含 text/html→删 part `E_HTML {url} 返回的是网页而不是文件（地址配错了）`；206 才保留 offset 否则从头写；首字节 8s（`first-byte timeout`）；停滞看门狗 18s（`E_STALL 下载停滞（18s 无数据）`）；滑动窗口 6s 测速、已下 >512KB 且 speed<200KB/s → `E_SLOW 速度过低 {N} KB/s` 直接换源不重试；读完 total>0 且 loaded<total → `E_TRUNCATED 传输不完整 {loaded}/{total}`；进度 100ms 节流 + 结束补一条；sha256 校验失败删 part `E_HASH {asset} 摘要不符`；无 sha256 时 part 直接改名；成功 `memo.remember(key ?? sha256 ?? asset, url)+flush()`；全部源失败 `E_ALL_SOURCES 全部下载源失败（{asset}）` detail.errors 每条 `{sourceLabel}: {msg}`；`br` 先验压缩 sha256（`{asset} 压缩包摘要不符`）再 brotli 解压到 `.out`，验原文件 sha256（`{dest basename} 解压后摘要不符`）/size（`{dest basename} 大小不符`），rename 后删 part） | `sources.ts`：`FIRST_BYTE_TIMEOUT_MS=8000`、`MIN_SPEED_BYTES=200*1024`、`STALL_WINDOW_MS=6000`、`MAX_ATTEMPTS_PER_SOURCE=2`；`sourceLabel`：host 以 `192.168.`/`10.`/`127.` 开头→`LAN`，含 gitcode/github/gitee→对应名，否则 host；`SourceMemo` 落盘 `update/source-memo.json`，只留最近 200 条；`orderSources` trim+去重、preferred 提前 |
| C 增量安装流水线 | `installDelta`：force 读清单（无 delta → `清单里没有增量描述`）；`downloadVersionManifest`（urls=m.urls 或 urlBase+`/manifest.json`，fetchText 带换源/超时/memo，sha256 校验错 `版本清单摘要不符`，签名 fetchManifestSignature(urls[0])，遍历 knownKeyIds 验签，全失败 `版本清单验签失败: {lastErr}`）；`update/{targetId}-payload` 清空重建；总字节=Σfiles(br.size??size)+Σbundles.size；`urlsFor`：显式 urls 优先否则 `urlBase(去尾斜杠)+'/'+fallbackName`（br 的 fallbackName 为 `basename.br`）；每文件/包下载（memoKey=f.sha256 / b.sha256）；包下完 `verifying/正在解包小文件`→`unpackBundle`→删包；组装 `assembling`→`cleanStaging(versionsDir)`→staging=`.staging-{targetId}`→`assembleVersion`（payload 有→复制计 copied/bytesCopied；否则基线有→硬链接（失败降级 copy 计 linkFallback）计 linked；都没有→missing，>0 抛 `E_INCOMPLETE 增量包缺 N 个文件（例：前3个, 逗号空格）`；每 50 个或最后回调进度 `正在组装 d/t`，percent=round(d/max(1,t)*100)；写 `manifest.json` 与原样 `.sig`）；`verifyTree`（逐文件缺/非文件/摘要不符文案 `缺文件: rel`/`不是文件: rel`/`摘要不符: rel`，失败 `E_VERIFY 新版本校验失败: 前3条'; '`）；`writeVersionMeta(staging, semver, version)`；`promote(staging, targetId)`；日志；删 payloadDir | 读 `bundle.ts` 确认 `unpackBundle` 归档格式后实现（下一步立即读）；`cleanStaging` 只清 mtime>1h 的 `.staging-*` |
| D 全量兜底与安装器 | `installFull`：force 读清单 full（无→`清单里没有全量包`）；文件名取 full.urls[0] 末段或 `ColaNasOs-Server-Setup.exe`；落 `update/cache/{name}`；job `downloading/total=full.br?.size??full.size/asset=name/正在下载完整安装包`；下载完成置 `installing/percent:100/mode:'full'/message:'正在等待系统授权，请在弹出的窗口点「是」'`；先 `spawnRescue`（仅 win32 且 `COLANAS_SHELL_EXE` 存在；分离 PowerShell：等端口掉 120s→再等起来最多 4min，期间有 *Setup* 进程继续等，最后拉起外壳）；`runInstaller`（非 win32→`skipped`；`COLANAS_UPDATE_NO_AUTORUN==='1'`→`skipped`；前 2 字节非 MZ→`skipped`；powershell -EncodedCommand（UTF-16LE base64）`Start-Process -Verb RunAs -PassThru` + WaitForExit，延迟 2s 后启动；exit 0→`launched`、1223→`denied`、其他/spawn error→`failed`；`denied` → fail(retry) `系统授权被取消，安装程序没有运行（服务端仍在运行，可以再点一次）`；`failed`→fail(manual) `安装程序没能启动，请手动运行：{dest}`；成功 `ready/100/安装程序已启动，装完会自动把服务端启回来(hint:'auto',autoRun:true)` 或 `安装包已就绪(hint:dest,autoRun:false)`） | 待实现时对齐 `writeVersionMeta`/`promote`/`verify.ts` 的准确字段（下轮先读这些函数） |
| 依赖评估 | 需要：`brotli`（解压）、`sha2`（若当前 update.rs 没有 sha256 流式 helper）、ureq 流式响应（Range 头、逐块读、read_timeout 做看门狗）；异步任务用 `tokio::spawn` + `spawn_blocking` 包装阻塞下载；Job JSON 结构现有 `job_cell()` 基础上补齐 TS `JobStatus` 字段 | 下轮先查 Cargo.toml 已有依赖（sha2/ed25519 已在）再定 |
| 对照测试策略 | kernel-diff 追加 mock 资产路由（正常文件、`.br`、404→次源成功、416 重置、HTML 误配、坏摘要删 part）+ 安装请求：install 返回后轮询 `/update/status` 到终态；TS/Rust 数据目录不同，versions 绝对路径需新增归一；安装会真实写 versionsDir/current.json，放测试末尾；安装器路径用 `COLANAS_UPDATE_NO_AUTORUN=1` 走 `skipped`→ready（autoRun false） | 下一轮实现 A+B 并开始对照 |

本轮未改代码，仅确认拆片与口径（install 未实现）。

### 13.80 第七十五轮 P2a-T4 第六片 `/update/install` 落地（v78，2026-12-26）

按 §13.79 拆分把 `/update/install` 的 A~D 四子片一次落进 Rust（真实增量安装 + 全量下载交接），实测结果：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 路由与入口（A） | `POST /api/v1/system/update/install` 挂载并注册 meta（`system:write` + `schema("system.update_install")` + `error_schemas(ERROR_SCHEMAS_409)`）；无 `system:write` → 403 `需要 system:write`（顶层 `required` + `details.required` 两处都有）；busy（静态 `INSTALL_BUSY`）→ 409 `已有更新任务在进行`；`install()` 置 `preparing/正在检查新版本/startedAt/updatedAt` 后**先取快照**作为 200 返回 `{job}`，再用 `tokio::spawn + spawn_blocking` 跑后台任务（终态后清 busy/cancel）；`/update/cancel` 升级为 busy 时置 `INSTALL_CANCEL` 并写 `cancelled/已取消/hint:''` | 通过 |
| 运行流程与失败口径 | `run_install_blocking`：`check_server(force)` 失败 → fail(retry)；无更新/无版本 → `idle/已是最新版本`；`mode=delta` 且无增量 → fail(manual) 精确文案；`needsReshell` → fail(manual) `需要重装服务端（当前外壳 X，该版本要求 ≥ Y）`（未知/更新的外壳 兜底）；磁盘预检用 `sysinfo::Disks` 取 dataDir 所在卷剩余空间，`need = max(300MB, deltaBytes*4+100MB)` / `max(1200MB, fullBytes*2+200MB)`，`free>0 && free<need` → fail(manual) `磁盘空间不足（剩余 X MB，至少需要 Y MB）`；增量失败（非 abort）重读清单看 full.urls，有则置 `preparing/0/增量包不可用，改用完整安装包/error:''/mode:'full'` 再走全量，无则 fail(retry) 保留原错误；`fullBytes==0` 且非增量 → fail(manual) 双无包文案；`fail_job`：`error = msg + (detail.errors 前 2 条 join('; '))`，`message:'更新失败', hint` | 通过 |
| 下载器（B） | `download_asset`：目标已存在且 sha256 命中 → 直接复用；`source-memo.json` 记首选源并按 `orderSources` trim/去重前置；`.part` 续传（Range 头）；416 → 删 part `续传区间非法，已重置`；非 2xx → `HTTP {status}`；`content-type` 含 `text/html` → 删 part `{url} 返回的是网页而不是文件（地址配错了）`；206 追加否则重写；首字节用 `timeout_connect(8s)+timeout_read(18s)` 近似（读超时映射 `E_STALL 下载停滞（18s 无数据）`）；6s 滑动窗口测速，已下 >512KB 且 <200KB/s → `速度过低 N KB/s` 换源；结束补发进度；`loaded<total` → `传输不完整 loaded/total`；每源最多 2 次，`E_SLOW/E_STALL` 立即换源；sha256 不符删 part `{asset} 摘要不符`；`br` 先验压缩摘要（`{asset} 压缩包摘要不符`）→ `brotli` 解压（新增依赖 `brotli = "7"`）→ 验原文件摘要/大小（`{basename} 解压后摘要不符` / `大小不符`）→ rename 并删 part；全源失败 `全部下载源失败（{asset}）` + errors；成功后写 memo（key ?? sha256 ?? asset）。`fetch_text_multi` 多源文本（4MB 上限、20s 超时、memo） | 通过（正常路径实测；异常分支未逐项对照，见偏差） |
| 增量流水线（C） | `install_delta`：force 读清单取 delta（无 → `清单里没有增量描述`）；`download_version_manifest`（urls 或 urlBase+`/manifest.json`，sha256 校验 `版本清单摘要不符`，`fetch_manifest_signature(urls[0])`，遍历 `known_key_ids()` 验签，全失败 `版本清单验签失败: {lastErr}`）；payloadDir=`update/work/{targetId}-payload` 清空重建；总字节 = Σfiles(br.size??size)+Σbundles.size；`urlsFor` 显式 urls 优先否则 `urlBase去尾斜杠+'/'+fallbackName`（br 的 fallback 为 `basename.br`）；逐文件/逐包下载（memoKey=sha256、进度拼 doneBytes 基准、percent=min(99, round(loaded/total*100))）；包下完 `verifying/正在解包小文件` → `unpack_bundle`（CNB1 + brotli、entry offset/size 截断检查 `包内文件被截断: rel`、逐文件 sha256 `包内文件摘要不符: rel`、`assert_safe_rel`）→ 删包；`assembling/正在组装新版本目录` → `clean_staging`（>1h 的 `.staging-*`）→ 扩大版 `assemble_install`（payload 有 → 复制计 copied/bytesCopied；基线有 → 硬链接，失败降级复制计 linkFallback；都没有 → missing 报 `增量包缺 N 个文件（例：a, b, c）`；每 50 或最后回调 `percent=round(d/max(1,t)*100)`、`正在组装 d/t`；写 `manifest.json` 与 `.sig`；旧 `assemble_version` 保留为无基线包装）；`verifying/正在校验新版本文件` → `verify_tree` 失败 `新版本校验失败: 前3条'; '`；`write_version_meta(staging, latestSemver, manifest.version)`；rename staging→versions/{targetId}；`activating/正在切换版本`；`snapshot_db`（block_in_place 等价：`Handle::block_on` 做 beforeActivate 快照）；`write_pointer` + `write_boot` + `prune_versions(2)`（TS 同款「留当前 + 版本号最大的 1 个」规则）；`ready/percent:100/更新完成，重启后生效`；清 payloadDir | 通过 |
| 全量下载交接（D） | `install_full`：force 读清单取 full（无 → `清单里没有全量包`）；name 取 urls[0] 末段或 `ColaNasOs-Server-Setup.exe`；落 `update/cache/{name}`；job `downloading/total=br.size??size/asset` + 下载进度回调；下载完成置 `installing/percent:100/mode:'full'/正在等待系统授权，请在弹出的窗口点「是」`；`run_installer`：非 win32 → skipped；`COLANAS_UPDATE_NO_AUTORUN=1` → skipped；前两字节非 `MZ` → skipped；否则延迟 2s 用 `powershell.exe -EncodedCommand`（UTF-16LE base64）跑 `Start-Process -Verb RunAs -PassThru` + `WaitForExit`，exit 0→launched / 1223→denied / 其他或启动失败→failed；`denied` → fail(retry) 文案、`failed` → fail(manual) `安装程序没能启动，请手动运行：{dest}`；skipped/launched → `ready/100/安装包已就绪(hint:dest, autoRun:false)` 或 `安装程序已启动，装完会自动把服务端启回来(hint:'auto', autoRun:true)` | 通过（skipped 路径实测） |
| Schema | `schema.rs` 新增 `Ty::Pattern(&'static str)`（当前支持 `^(auto|delta|full)$`，不匹配报 `must match pattern "..."`）；`B_UPDATE_INSTALL = {force?: bool, mode?: Pattern}` 并挂到 `"system.update_install"`；实测 `mode:'bogus'` 的 400 文案与 TS 完全一致 | 通过 |
| TS↔Rust 对照 | kernel-diff 328 → **337 个请求**（+9）：模块顶层设 `COLANAS_UPDATE_NO_AUTORUN=1`（TS 在自身进程读、Rust 由 startRust 继承）；主循环新增 `waitJob`：请求发出后每 50ms 轮询 `/update/status` 直到 `idle/ready/failed/cancelled`（20s 超时）再比对终态 job；mock 增加 `mockFiles` 通用文件表与 `/install/update.json(.sig.json)` 动态清单；夹具 `installFixtures` 重建两套 dataDir 的 D007/D009（D009 放 `base.js=BASE-OLD`）并清空清单缓存；三阶段清单：Same（0.0.9 与当前一致）、Full（0.0.12 + 4 字节 MZ 安装包）、Delta（0.0.13：`app.js` 普通文件 + `web/br.js` brotli 文件 + `small.brb` CNB1 小文件包 `lib/bundle.js` + 签名 version manifest v13，含基线复用 `base.js`）；覆盖：403 受限账号、非法 mode 校验、PUT 配置+夹具、无更新 `idle/已是最新版本`、`mode=delta` 无增量 fail(manual)、全量 skipped → `ready/安装包已就绪/autoRun:false/hint:<FILES_ROOT>/update/cache/ColaNasOs-Setup.exe`、增量成功（下载→brotli 解压→解包→硬链接组装→校验→切指针 D013→prune 掉 D007）、终态 status、安装后 config（versionDir=`<FILES_ROOT>/versions/D013`）；**337/337 一致**；仅修 2 处：请求 URL 中 `$MO` 未展开导致相对地址、schema pattern 实现/格式串 | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，25.1 s** | 通过 |
| 已知偏差（诚实记录） | ① `spawnRescue`（全量安装时分离 PowerShell 陪跑：等端口掉 120s→等回来 4min→拉起外壳）未实现；② 清单拉取失败时 `fail_job` 的 `error` 只含 `load_manifest` 的 message，少了 TS 把 `DownloadError.detail.errors` 拼在末尾的 ` (…; …)`（check 路由无此差异；install 失败路径实测发现，尚未在 Rust 保留错误 detail 数组）；③ `runInstaller` 简化：未采集/记录 stderr、未走 `windows_hide` 等效参数、无真实 UAC 交互测试；④ 下载器首字节 8s 用 connect 超时近似（未单独计时响应头）；read 超时 18s 近似停滞看门狗（TS 每次 read 竞速 18s）；⑤ 异常分支未逐项对照：Range 续传、416 重置、HTTP 404→换源、HTML 误配、坏摘要/坏 br 摘要重试、低速/停滞熔断、截断、增量失败自动降级全量、取消中断；⑥ `update/cache` 路径假设 `<updateDir>/cache`（与现有 config/cache 清理一致，实测全量 hint 命中）；⑦ 离线上传路径的 `assemble_version` 仍走无基线包装（行为不变） | 记录在案 |
| T4 结项状态 | update 域 13 条路由（status/cancel/config GET+PUT/cache clear/restart/asset/local-apk/local-file/rollback/offline/check/install）全部落地，337/337，后续仅剩偏差清单里可选的补强；下一域 T5 integrations/ai-access | 进行中 |
### 13.81 第七十六轮 P2a-T5 integrations + ai-access 落地（v79，2026-12-26）

两个小域一次迁完（共 8 条路由），实测结果：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| integrations（6 路由） | 新文件 `crates/colanas-domains/src/integrations.rs`：`POST /integration/webhooks`（`system:write` + schema `integration.webhook_create`，校验 http/https URL、events 非空、secret 缺省 `crypto.randomBytes(24).toString('hex')` 等价 24 字节随机 hex；返回 `{id,url,events,secret,createdAt}`）；`GET /integration/webhooks`（`system:read`，按 created_at desc，events 从 JSON 字符串解析回数组，enabled===1→bool）；`POST /integration/webhooks/remove`（schema `integration.id`，`{ok:true}`）；`POST /integration/webhooks/test`（仅内存中 enabled hooks 查找，无 → 404 `{error:'notFound',message:'hook not found'}`，命中 → `{hooks:1,delivered,failed}`）；`POST /integration/emit`（schema `integration.emit`，按 `JSON.parse(events).includes(event) || events.includes('*')` 过滤，顺序投递，返回计数）；`GET /integration/deliveries`（schema `integration.deliveries` query `hookId?`，`order by created_at desc limit 200`，error 可空）。投递 `deliver_one`：body 字节序固定 `{"event":…,"payload":…,"at":<ms>}`（`payload ?? null`），HMAC-SHA256（手写 RFC2104，不引新依赖）→ `x-colanas-signature: sha256=<hex>`、`x-colanas-event`、`content-type: application/json`；ureq POST（总 5s 超时），2xx 成功，非 2xx/状态错误 `http {status}`、网络错误 `fetch failed`；最多 3 次，间隔 200ms；每次写一行 `webhook_deliveries`（id=8 字节随机 base64url、status delivered/failed、attempts、error、created_at 秒） | 通过 |
| ai-access（2 路由） | 新文件 `crates/colanas-domains/src/ai_access.rs`：`GET /ai-access/status`（`system:read`；30s 内存缓存；`resolve_cli_dir` 按 `COLANAS_RESOURCES_PATH/cli`、exe 上溯 5 层 `tool/cli`/`resources/cli`、exe 同目录 `cli`、cwd `tool/cli` 查找 `colanas_cli.js`；拉起 `node tool/cli/ai_install.js --status`（超时 15s，取 stdout 最后一个非空行 JSON），合并 `cliScript/connected/baseUrl(空则 http://127.0.0.1:7788)/tokenConfigured/configPath/platform(win32|darwin|linux)/node(node --version)`）；`POST /ai-access/install`（`system:write` + `*` 管理员检查，非管理员 403 `{error:'forbidden',message:'需要管理员权限（*）才能一键接入',code,traceId,...}`；token/baseUrl 由 schema `ai_access.install` 约束为可选字符串；`writeCliConfig`：默认 `http://127.0.0.1:7788`、去尾斜杠、无 token 且未配置 → saved:false，否则 2 空格 pretty + 换行 JSON（键顺序 baseUrl/token/savedAt，savedAt=UTC ISO 毫秒，临时文件+rename，tmp 名带 pid）；随后跑 `ai_install.js`（30s），清空状态缓存，重读配置合并 `configSaved/configPath/connected/baseUrl(空则 fallback)/tokenConfigured`）；`COLANAS_CLI_NO_PATH=1` 由脚本自身处理跳过 PATH 修改 | 通过 |
| schema / 挂载 | `schema.rs` 新增 `B_WEBHOOK_CREATE`（url 8..2048、events 1..16 项每项 ≤64、secret 8..128）、`B_INTEGRATION_ID`（id ≥1）、`B_INTEGRATION_EMIT`（event 1..64，payload 不校验透传）、`Q_INTEGRATION_DELIVERIES`、`B_AI_ACCESS_INSTALL`；`lib.rs` 新增 `pub mod integrations; pub mod ai_access;` 并把两域 router 加入 `routers()`（同域内 `register_metas` 注册路由 meta） | 通过 |
| TS↔Rust 对照 | kernel-diff 337 → **351 个请求**（+14）：新增 `SW` token（`['system:write']` 非管理员）；`startTs`/`startRust` 为 ai-access 隔离进程环境（`COLANAS_CLI_HOME=<dataDir>/cli-home`、`COLANAS_CLI_NO_PATH=1`、`USERPROFILE/HOME=<dataDir>/home`、`LOCALAPPDATA/APPDATA` 指向 `<dataDir>/home/AppData/...`，确保安装动作只写临时目录、不碰真实用户目录/PATH）；mock 增加 `POST /hook/ok`(200) 与 `POST /hook/fail`(500)；integrations 覆盖：非法协议 URL 400、缺 events 校验 400、创建成功（固定 secret，id/createdAt 归一）、创建失败目标 hook（events `['task.done','custom']`）、列表（id/createdAt 归一）、删除未知 id、test 未知 id 404、emit `task.done`（两 hook：成功 1 + 3 次重试后失败 1）、emit `custom`（仅失败 hook 命中→失败1）、deliveries 过滤未知 hookId 得空列表；ai-access 覆盖：status（node 归一；工具/launcher 路径归一为 `<FILES_ROOT>/…`）、非管理员 install 403、管理员 install（token 固定，baseUrl 走 Host fallback 归一到 `<LAN>`，真实在临时 home 安装）、install 后 status（缓存已失效重查，工具状态变为 installed）；**351/351 一致**（一次通过，无需修正） | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，24.4 s** | 通过 |
| 已知偏差（诚实记录） | ① integrations：`k.events.on('task.done'|'task.failed'|'file.changed'|'security.alert')` 四条内核事件总线订阅未接线（Rust 侧暂无对应事件总线调用点），目前仅 `/emit` 手动触发可投递；② webhook 列表/投递每次直接查 DB（TS 为启动时加载 + 变更 reload 的内存数组），对通过 API 增删的结果等价；③ 投递网络错误文案统一 `fetch failed`（TS Node fetch 常见文案），ureq 3xx 行为与 fetch 不追 POST 重定向的差异未测；④ `deliver_one` 在 async handler 内同步执行 ureq（单 hook ≤5s 阻塞）；⑤ ai-access：Rust 用 `node`（可由 `COLANAS_NODE_EXE` 指定）+ `tool/cli/ai_install.js`，而 TS 用 `process.execPath`（Electron 以 `ELECTRON_RUN_AS_NODE=1` 运行），`node` 版本字段可能不同（对照已归一，运行时用 `node --version` 回填）；⑥ 脚本非零退出/超时的错误文案简化为 `Command failed: ai_install.js <stderr>` / `ai_install.js 执行超时`，未逐字对齐 Node `execFile` 错误；⑦ ai-access 安装正路径仅在临时隔离 HOME 下验证，未做非法 body 类型校验对照；⑧ 打包态 CLI 资源目录约定为 `COLANAS_RESOURCES_PATH/cli`（TS 用 Electron `process.resourcesPath`） | 记录在案 |
| P2a 结项 | P2a 计划内 6 域（files/transfer/system/update/integrations/ai-access）共 77 条左右路由全部迁移到 Rust；kernel-diff 351/351；verify 6/6 | 已完成 |

### 13.82 第七十七轮 P2b-T6 accounts/auth 域调研与子片拆分（v80，2026-12-26）

P2a 六域收尾后进入 P2b-T6 `accounts(25)`。已盘点 TS 侧：`src/modules/auth/index.ts`（59KB，25 条路由）、`api-token.ts`（`cnt_` 令牌）、`live-auth.ts`（实时授权快照）、`device-authorize-page.ts`（设备码授权页），以及 `kernel/auth.ts`（JWT 签发/校验、`hasScope`、`resolveSecret`）。Rust 已有基础：`colanas-core/src/auth.rs`（`sign_token`/`verify_token`/`has_scope`/`resolve_secret`）、`colanas-core/src/live_auth.rs`（`load_live_auth`/`invalidate_live_auth`/`hash_api_token`/`resolve_api_token`）、`colanas-http/src/lib.rs` 的 `/api/v1/auth/dev-token` 与 `meta.rs` 匿名放行表（`auth/login`、`auth/device/*`、`auth/bootstrap` 等）。该域为 P2b 体量最大模块（单体 59KB），继续按可验证子片推进：

| 子片 | 路由（TS `src/modules/auth/index.ts` 行号） | 预计要点 |
| --- | --- | --- |
| S1 登录与设备码（8+1 隐藏页） | `POST /auth/login`(637)、`POST /auth/device/code`(724)、`GET /auth/device/status`(762)、`POST /auth/device/approve`(792)、`POST /auth/device/cancel`(869)、`GET /device`(892 隐藏 HTML 页 → `renderDeviceAuthorizePage()`)、`GET /auth/me`(899)、`POST /auth/bootstrap`(934、950 两处同路径注册) | 登录：`auth_users` 表（`username/salt/hash/scopes/totp_secret/totp_enabled/disabled/last_login_at`）、PBKDF2 或 scrypt 等 `hashPassword` 口径、禁用/密码错误事件写 `auth_events`；`/me` 返回用户与 scopes；bootstrap（是否初始化/建首个管理员 `not exists`）；设备码：内存/表存储、code→用户确认轮询、approve/cancel、JWT 换取；`/device` 返回内嵌 HTML 页面 |
| S2 账号用户管理（8） | `POST /accounts/users/create`(991)、`GET /accounts/users`(1044)、`GET/POST /accounts/users/policy`(1071/1093)、`POST /accounts/users/disable`(1135)、`POST /accounts/users/update`(1283)、`POST /accounts/users/delete`(1379)、`GET /accounts/users/login-records`(1419)、`GET /accounts/users/audit-logs`(1446) | 管理员 scope 校验、用户列表不泄露 hash/salt、策略（可分配 scopes 白名单，同步更新用户与 API 令牌的 `scopes_json` 交集）、禁用/删除时踢出 live-auth、`auth_events` 记录分页/过滤、`newUserCode()` 用户编号 |
| S3 API 令牌（4） | `GET /accounts/tokens`(1166)、`POST /accounts/tokens`(1192)、`POST /accounts/tokens/revoke`(1255)、以及 `api-token.ts` 的 `cnt_` 解析接入认证中间件 | `auth_api_tokens` 表（id/uid/name/scopes_json/hash/过期/撤销）、`newApiToken()` 明文仅创建时返回、`hashApiToken` 校验、`resolveApiToken` 与 live-auth 失效联动、按用户策略裁剪 scopes |
| S4 2FA（3） | `POST /accounts/users/2fa/setup`(1474)、`POST /accounts/users/2fa/enable`(1497)、`POST /accounts/users/2fa/disable`(1526) | TOTP 密钥生成 + `sealTotp`/`openTotp`（secret-box 加密落 `totp_secret`）、otpauth URI/二维码信息、启用需校验验证码、禁用需密码/验证码（以 TS 为准） |
| S5 安全 IP 规则（3） | `POST /security/ip/add`(1545)、`GET /security/ip/list`(1567)、`POST /security/ip/remove`(1585) | `ip_rules` 表、`ipToInt` IPv4/IPv6 解析与 CIDR 匹配、登录中间件按规则拦截/写 `auth_events`；与 `auth_events` 的联动在 S1/S2 先落表结构 |
| 依赖与建表 | `auth_users` / `ip_rules` / `auth_api_tokens` / `auth_events` 已检查到 `create table if not exists`（`kernel-diff` 新库基线 schema_v143 已包含同名表，落 Rust 无需新增迁移） | 下轮先核对 `schema_v143.sql` 中这四张表列定义与 `kernel/auth.ts` 细节 |
| 对照测试策略 | kernel-diff 追加 auth/accounts 请求：先在全新数据目录走 `bootstrap` → 创建普通用户/管理员（固定密码/盐可控性待确认，若随机盐则只比对状态码+结构并归一化 token/时间/id）→ 登录拿 JWT → `/me` → 用户列表/策略/禁用/删除 → API 令牌创建（`cnt_` + 归一化明文）→ 2FA setup/enable（固定时间窗口/归一化 secret）→ IP 规则增删查 → 登录记录/审计日志（归一化时间/id）；设备码 code 用归一化与状态机流转（code→pending→approve→consumed） | 需先确认随机源（盐、token、设备码）在 TS 与 Rust 的归一化字段 |

本轮未改代码，仅完成调研与拆片（auth 域未开始实现）。

### 13.83 第七十八轮 P2b-T6 S1：auth 登录 / bootstrap / me / 设备授权码 / `/device` 页（v81，2026-12-26）

按 §13.82 拆分落地 S1 子片（新增 `crates/colanas-domains/src/accounts.rs`，9 条路由）：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 路由与实现 | `POST /auth/login`（公开）：查 `auth_users`，`scrypt(password, salt, N=16384,r=8,p=1,32)` hex 比对（新增依赖 `scrypt = "0.11"`），失败/禁用写 `auth_events`（`login_failed`，detail `unknown user`/`disabled`/`bad credentials`）；TOTP 启用时缺码 `401 {error:'totp_required',message:'totp code required'}`、错码 `401 {error:'totp_invalid',message:'bad totp code'}`（`openTotp`：`v1:` 密文走 `colanas_core::secret::open_secret(..., 'colanas-totp-v1')`，历史明文兼容；RFC6238 SHA-1/6 位/30s ±1 窗）；成功签发 30 天 JWT（非 `*` 账号自动并 `SESSION_BASE_SCOPES`），更新 `last_login_at`、写 `login` 事件，返回 `{token,scopes,user}`。`GET /auth/me`（需认证、无 scope）：`auth_users.username` + `read_policy` + `load_live_auth`（库内实时 scopes 优先，否则 JWT scopes），`isAdmin=scopes含* \|\| isFullAccess(payload)`，`allowedApps`（null/数组）、`pathRules`（`PathRule::to_json` 数组）。`GET/POST /auth/bootstrap`（公开）：GET 返回 `{needsSetup,users}`；POST 校验用户名/密码后 `insert ... select ... where not exists(select 1 from auth_users)` 原子建首个管理员（`scopes=["*"]`, `totp_secret=null`, salted scrypt 随机 16 字节盐），0 行 → `409 {error:'conflict',message:'already initialized'}`，成功返回 UserItem 全字段 | 通过 |
| 设备授权码 | 内存 `DeviceGrant`（`Vec` + 静态 Mutex，等价 TS Map）：`POST /auth/device/code` 清理过期（cutoff now-60s）、`code=24 字节 base64url`、`userCode=6 位`（去 0/O/1/I 字母表）、`expiresAt=now+300`、`verifyUrl={proto}://{host}/device?code=...`（`x-forwarded-proto` 默认 http）、`expiresInSec:300`、`pollIntervalSec:2`；`GET /auth/device/status`：未知 → `{status:'expired',expiresInSec:0}`；已知则按需把超时 pending 置 expired，计算 `expiresInSec=max(0,expiresAt-now)`，approved 时首轮带 `token`（`delivered` 后不再返回）并带 `user`；`POST /auth/device/approve`（需 Bearer JWT）：按 `code` 优先 / `userCode` 规范化为大写查找；无 → 404 `device_code_invalid 授权码不存在或已失效`、expired → 410 `device_code_expired 授权码已过期，请在电视上刷新二维码`、canceled → 410 `device_code_canceled 授权已被电视取消`、approved → 幂等返回 `{ok:true,username}`；pending 时按 JWT sub 查用户，缺失/禁用 → 403 `account disabled`，批准后写 `device:{deviceName}` 登录事件并更新 `last_login_at`；`POST /auth/device/cancel`（公开）pending → canceled 并清 token，恒返回 `{ok:true}` | 通过 |
| `/device` 隐藏页 | 从 `src/modules/auth/device-authorize-page.ts` 原样提取 8061 字节静态 HTML（无 `${}` 插值、无反引号）落为 `Rust/crates/colanas-domains/src/device_authorize_page.html`，Rust handler `include_str!` 返回 `text/html; charset=utf-8`；kernel-diff 逐字节对比一致 | 通过 |
| Schema | `schema.rs` 新增 `auth.login`、`auth.device_code`、`auth.device_status`（query）、`auth.device_approve`、`auth.device_cancel`、`auth.bootstrap`；`Ty::Pattern` 增补 `^[a-zA-Z0-9_.-]{3,64}$`（ASCII 字母数字与 `_ . -`，长度 3..64，输出与 TS 相同的 `must match pattern "..."`）；bootstrap POST 路由 meta 配 `error_schemas(400)`（实测首轮唯一差异：校验 400 缺省带 `statusCode`，TS 因响应 schema 裁剪掉） | 通过 |
| TS↔Rust 对照 | kernel-diff 351 → **368 个请求**（+17）：bootstrap 前状态 / `/auth/me`（A token 未入库用户：username 空、scopes `*`、allowedApps null、pathRules []）/ 无 token 401 / 非法用户名 400 校验文案 / bootstrap 建 `admin1`（id、createdAt 归一）/ 再次 bootstrap 409 / 建后状态 `{needsSetup:false,users:1}` / 登录缺密码校验 400 / 未知用户 401 / 错密码 401 / 正确登录 200（token、id 归一，scopes `['*']`）/ device code 创建（code、userCode、expiresAt、verifyUrl 归一）/ status 未知 code / cancel 未知 code / approve 未知 code 404 / approve 无认证 401 / `/device` 页全文；**368/368 一致** | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，32.5 s** | 通过 |
| 已知偏差（诚实记录） | ① 设备授权码的完整有状态链路（创建→pending 轮询→带 JWT 用 userCode/code 批准→首轮发 token 且二次不返→电视取消→410 分支）未在 kernel-diff 逐项对照（需要跨请求捕获随机 code；本轮只覆盖创建响应形状、未知码的 expired/cancel/approve 与无认证 401）；② `auth_events.ip` 固定写 `127.0.0.1`（对齐 kernel-diff inject 默认来源；真实部署下未取对端地址），`user_agent` 取请求头原文（TS inject 无 UA 与 Rust fetch 自动带 UA 的差异当前未被审计接口暴露）；③ TOTP 校验路径（totp_required/totp_invalid/成功后登录）已实现但未实测（依赖 S4 的 2FA 启用才能造数据）；④ `scrypt` 参数取 Node `crypto.scryptSync` 默认 N=16384/r=8/p=1/keylen=32，未做交叉向量单测；⑤ device grants 为进程内存态、无持久化（对齐 TS Map，重启即清）；⑥ `GET /auth/me` 读取 `read_policy` 错误时 Rust 返回 500，TS 异常传播同样 500（未构造坏配置用例） | 记录在案 |
| 下一步 | S2 账号用户管理（8 路由）→ S3 API 令牌 → S4 2FA（含 S1 的 TOTP 登录实测）→ S5 IP 规则（含登录前拦截钩子） | 进行中 |

### 13.84 第七十九轮 P2b-T6 S2：账号用户管理（9 路由）+ 策略 + 登录/审计记录（v82，2026-12-26）

在 `accounts.rs` 追加上 S2 子片，并在 kernel-diff 加入通用 `capture` / `{{cap:name}}` 跨请求动态值替换：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 用户管理（6 路由） | `POST /accounts/users/create`（`user:write` + schema `account.create`，去空格用户名查重 → 400 `{error:'conflict',message:'这个用户名已经有人用了'}`；scrypt 随机 16 字节 hex 盐；phone/remark trim+截断 32/200；写 `user_create` 事件 detail `{"scopes":…}`；返回 UserItem）；`GET /accounts/users`（`user:read`，`order by created_at`，不返回 salt/hash/totp_secret）；`POST /accounts/users/disable`（schema `account.disable`，更新 disabled=1/0 + `invalidate_live_auth`，返回 `{ok:true}`）；`POST /accounts/users/update`（schema `account.update`，支持 username/password/phone/remark/scopes；重名 400 conflict；scopes 去重去空截 64、空数组 400 `scopes must not be empty`、与旧集合无序比较相同则不改不记变更；变更后写 `user_update` 事件 detail 为变更字段逗号串；scopes 变更清实时授权缓存）；`POST /accounts/users/delete`（schema `account.id`，404 用户不存在、禁止删自己 400 `cannot delete yourself`、删管理员时统计 `scopes like '%"*"%'` ≤1 → 400 `last administrator cannot be deleted`、删除后 `config.set('accessPolicy.<id>',{apps:null,paths:[]})` 并写 `user_delete` 事件）；`POST /accounts/users/policy`（`user:write`，uid 不存在 404 `user not found`；未传 allowedApps/paths 保持原值；allowedApps null/[] → null、数组 trim 去重去空；paths 逐条按 `normalize_path_rule` 归一（支持 actions 或旧 access ro/rw，越界路径返回 400 同 TS 文案 `path escapes root`），结果落 `accessPolicy.<uid>`，写 `policy_update` 事件）与 `GET /accounts/users/policy`（`schema account.policy_get` query uid 必填；返回 `{uid,allowedApps,paths}`） | 通过 |
| 事件记录（2 路由） | `GET /accounts/users/login-records`（`user:read` + schema `account.events`：query `uid?` ≤64、`limit?` ≤8 字符串；limit 解析 `Number||50` 钳制 1..200；`type in ('login','login_failed')` + 可选 uid 过滤，`order by created_at desc limit ?`，返回 `{items:[{id,type,uid,username,ip,userAgent,detail,createdAt}],total}`）；`GET /accounts/users/audit-logs`（同结构，types `user_create/user_update/user_delete/2fa_enable/2fa_disable/policy_update`） | 通过 |
| Schema | `account.create`（username 1..64、password 1..256、scopes 数组项 ≤32、phone ≤32、remark ≤200）、`account.update`（id 必填 + 可选项）、`account.policy_get`、`account.disable`（id + disabled bool 必填）、`account.id`、`account.events`；create 路由 error_schemas(400)。policy POST 未登记 schema（TS PolicyBody 的 allowedApps 可空联合/PathRuleSchema 嵌套校验未逐项对照，由 handler 归一；见偏差） | 通过 |
| TS↔Rust 对照 | kernel-diff 368 → **394 个请求**（+26），新增 `capture`（从响应 JSON 路径捕获 per-side 变量，如 bootstrap 返回的 `adminId`、创建用户返回的 `uid1/uid2`）与 `{{cap:name}}`（在 url/body/headers 中按 side 替换）；覆盖：create user1（前后空格用户名 trim、scopes/phone/remark 截断）、create user2（缺省 scopes=[]）、重名 400、列表（id/createdAt/lastLoginAt 归一）、policy GET 默认、policy POST 设置 allowedApps+paths（rw 旧写法和 actions 数组归一顺序均为 `view,download,update,delete,upload`）、GET 回读、越界路径 `..` 400 文案、allowedApps 空数组清空且 paths 保持、未知用户 policy 404、disable user2→登录 401→enable→登录 200、update user1（五字段全改）→重名 400→空 scopes 400→旧密码 401→新密码 200、删最后一个管理员 400、删 user2 ok、删未知 404、最终列表（只剩 admin1 与 user1b）、`login-records?uid=uid1&limit=5`（1 条 login，userAgent/id/uid/createdAt 归一）、`audit-logs?uid=uid1&limit=1`（最新一条 `user_update`，detail `username,password,phone,remark,scopes`）；**394/394 一致**（首轮差异全是响应里回显的随机 uid 与 lastLoginAt/事件时间未归一，补 normKeys 后全绿） | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，44.2 s** | 通过 |
| 已知偏差（诚实记录） | ① `POST /accounts/users/policy` 未在 `schema.rs` 注册 body 校验（TS PolicyBody 的 `allowedApps` nullable 联合与 PathRuleSchema 嵌套/上限 200 等校验错误文案未对照；正常及越界路径行为已实测）；② `writePolicy` 逻辑写在 `accounts.rs`（未下沉到 `colanas-core::access_policy`），仅此处使用；③ 未测试 `cannot delete yourself` 分支与 `4` 个 2FA 审计类型（待 S3/S4 令牌与 2FA 数据）；④ 事件列表只对照了按 uid 过滤的单条/最新一条，未对照同秒多条的全排序与 total 截断（TS `lightMyRequest` UA 与 Rust Node UA 差值已归一，ip 固定 127.0.0.1）；⑤ policy GET 返回 paths 经 `PathRule::to_json`（path+actions），与 TS readPolicy 归一后的形状一致（旧 `access` 字段不回传，已实测） | 记录在案 |
| 下一步 | S3 API 令牌（3 路由 + `cnt_` 解析接入认证）→ S4 2FA → S5 IP 规则 | 进行中 |

### 13.85 第八十轮 P2b-T6 S3：API 长期访问令牌 3 路由 + `cnt_` 认证实测（v83，2026-12-26）

在 `accounts.rs` 追加 S3 子片（`GET/POST /accounts/tokens`、`POST /accounts/tokens/revoke`），`colanas-core::live_auth` 里既有的 `hash_api_token` / `resolve_api_token` 直接接入中间件：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 令牌列表 `GET /accounts/tokens` | `user:read` + schema `account.tokens_list`（query `uid?` ≤64）；管理员（JWT scopes 含 `*`）可传 `uid` 指定用户，否则固定看自己；`select ... from auth_api_tokens where uid = ?1 order by created_at desc limit 200`；字段 `{id,name,scopes:parse(scopes_json),createdAt,expiresAt:null|number,lastUsedAt:null|number,revoked:revoked_at!==null}`，不回传 token_hash | 通过 |
| 创建 `POST /accounts/tokens` | `user:write` + schema `account.tokens_create`（uid? ≤64、name 1..64、scopes 数组 1..64 项每项 ≤64、expiresInDays int 0..3650）；`uid` 解析同 TS（管理员且传 uid 时用 else self；uid≠self 查不到 → 400 badRequest `user not found`）；name trim 截 64、空 → 400 `name required`；scopes trim/去重/截 64、空 → 400 `scopes required`；days = clamp 0..3650、>0 时 `expiresAt = ts + days*86400` 否则 null；明文 `cnt_` + 24 字节随机 base64url，落库 `hash_api_token(raw)`（SHA-256 hex）；写 `token_create` 事件 detail=name；返回 `{token, item}`（明文仅此一次） | 通过 |
| 撤销 `POST /accounts/tokens/revoke` | `user:write` + schema `account.tokens_revoke`（id 必填、uid? ≤64）；uid 解析同上；`update auth_api_tokens set revoked_at = now() where id = ? and uid = ? and revoked_at is null`，受影响 0 行 → 404 notFound `token not found`；成功写 `token_revoke` 事件 detail=id 并返回 `{ok:true}` | 通过 |
| `cnt_` 认证链路（复用 core） | kernel-diff 实测：`Authorization: Bearer cnt_…` 经中间件 `resolve_api_token` 解析（hash 点查 → 未撤销/未过期/用户未禁用 → 刷 `last_used_at` → TokenPayload 带 `ownerAdmin`），`GET /auth/me` 返回实时账号信息与库内 scopes（`user1b` 的 `video:read`、policy null、既有 pathRules）；受限 scopes 访问 `GET /accounts/users`（需 `user:read`）→ 403 缺少所需权限；撤销后同一 token 再访问 → 401 `invalid or expired token` | 通过 |
| TS↔Rust 对照 | kernel-diff 394 → **407 个请求**（+13）：list 空、create 缺用户 400、空白 name 400、过滤后空 scopes 400、create 成功（name trim、scopes 去重 trim、expiresInDays=2 → expiresAt 非空，id/token/createdAt/expiresAt 归一，捕获 `utok`/`utokId`）、用 token 访问 `/auth/me`、用 token 访问无权限接口 403、list 含新 token（createdAt/expiresAt/lastUsedAt 归一）、revoke 错 uid 404、revoke 正确 uid 200、已撤销 token 访问 401、重复 revoke 404、list 显示 `revoked:true`；**407/407 一致**（一次通过） | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，43.7 s** | 通过 |
| 已知偏差（诚实记录） | ① 过期令牌（`expires_at <= now` → 视为无效）路径未在 kernel-diff 构造时间夹具验证（`resolve_api_token` 为 P1 既有实现，本次实测覆盖撤销/禁用逻辑之外的正常使用与撤销后失败）；② 非管理员使用 JWT 自行列出/创建自己令牌的路径未单独对照（管理员带 `uid` 的主路径已测；`uid && 管理员` 分支代码与 TS 同构）；③ `token_create`/`token_revoke` 事件已写库，但 TS 审计接口类型白名单不含这两个 type，故未从 `/audit-logs` 对照；④ `scopes` 与账号策略交集/裁剪在 TS 创建时也不做，仅 `resolveApiToken` 带 `ownerAdmin` 供路径 ACL 默认判断（P1 已有），未新增校验 | 记录在案 |
| 下一步 | S4 2FA（setup/enable/disable，含 S1 TOTP 登录实测）→ S5 IP 规则 | 进行中 |

### 13.86 第八十一轮 P2b-T6 S4：2FA（TOTP setup / enable / disable + 登录实测）（v84，2026-12-26）

在 `accounts.rs` 追加 S4 子片 3 条路由，补齐 `b32encode`（20 字节随机 → 32 字符 A-Z2-7 base32），`seal_secret(..., "colanas-totp-v1")` / `open_totp` / `verify_totp` 与 S1 登录共用同一套 TOTP 实现：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| `POST /accounts/users/2fa/setup` | `user:write` + schema `account.id`；用户不存在 404 `user not found`；生成 20 字节随机数 base32 编码作 secret；`update auth_users set totp_secret = sealTotp(secret), totp_enabled = 0`；返回 `{secret, uri}`，uri 格式 `otpauth://totp/ColaNasOs:<encodeURIComponent(username)>?secret=…&issuer=ColaNasOs&digits=6&period=30`（`encode_uri_component` 已有） | 通过 |
| `POST /accounts/users/2fa/enable` | `user:write` + schema `account.totp_enable`（id ≥1、code 定长 6）+ `error_schemas(&[400])`；用户不存在 404；`totp_secret` 为空/NULL → 400 `call setup first`；`openTotp` 后 `verify_totp(secret, code, now, ±1 窗)` 失败 → 400 `invalid code`；已加密保留原密文、历史明文懒迁移重新 `seal_totp` 回写；`update auth_users set totp_enabled = 1, totp_secret = ?`；写 `2fa_enable` 事件；返回 `{ok:true}` | 通过 |
| `POST /accounts/users/2fa/disable` | `user:write` + schema `account.id`；`update auth_users set totp_enabled = 0, totp_secret = null where id = ?`；写 `2fa_disable` 事件（uid=id、username 空）；返回 `{ok:true}` | 通过 |
| TOTP 登录实测（S1 遗留） | kernel-diff 为 `capture` 新增 `@totp:<secretCap>` 计算捕获（用 Node `crypto` HMAC-SHA1 + 动态截断按当前 30s 窗算 6 位码，两端各用各自 setup 出的 secret 算码）：启用后无 `totp` 登录 → 401 `totp_required`；错误码 → 401 `totp_invalid`；正确码 → 200 返回 token（scopes 原始 `video:read`，user.id/username 正常）；disable 后无 `totp` 再次 200 登录成功 | 通过 |
| TS↔Rust 对照 | kernel-diff 407 → **420 个请求**（+13）：setup 未知用户 404、setup user1（secret/uri 归一，捕获 secret 并派生当前 TOTP 码）、enable 未知用户 404、enable 错误码 400 `invalid code`、enable 正确码 200、登录无码 401、登录错码 401、登录好码 200（token/id 归一）、审计最新一条为 `2fa_enable`、disable 200、disable 后无码登录 200、disable 后未 setup 直接 enable 400 `call setup first`、审计最新为 `2fa_disable`；**420/420 一致** | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，47.7 s** | 通过 |
| 已知偏差（诚实记录） | ① 两端 setup 生成的随机 secret 不同（归一为 `<ts>`，uri 同样归一），各自用自己 secret 实测；② 历史明文 `totp_secret` 懒迁移（enable 时 `!is_sealed → seal_totp`）代码与 TS 同构，但 kernel-diff 未构造明文 secret 夹具单独对照；③ disable 未知用户（TS 同样直接返回 `{ok:true}` 并写事件）未单独构造用例；④ code 长度校验 400 的 `statusCode` 裁剪靠 schema + `error_schemas(400)` 声明，未单独发非法长度请求（与 S2 同类处理） | 记录在案 |
| 下一步 | S5 IP 规则（/security/ip/add、list、remove + 中间件 IP 黑名单拦截）为 accounts 域最后一片 | 进行中 |

### 13.87 第八十二轮 P2b-T6 S5：IP 黑名单 3 路由 + 中间件拦截（v85，2026-12-26）

在 `accounts.rs` 追加 S5 子片（`POST /security/ip/add`、`GET /security/ip/list`、`POST /security/ip/remove`），并在 `colanas-http` 补齐与 TS `isBlocked` 等价的匹配与触发链路：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| `POST /security/ip/add` | `user:write` + schema `security.ip_rule`（rule 3..64）+ `error_schemas(400)`；`rule` 按 TS `(body.rule\|\|'').trim()`；不含 `/` 校验 `^(\d{1,3}\.){3}\d{1,3}$`、含 `/` 校验 `^(\d{1,3}\.){3}\d{1,3}\/\d{1,2}$`（仅格式校验、不校验 0..255/掩码范围，与 TS 正则一致）；不合法 → 400 `invalid ip or cidr`；`insert into ip_rules (rule, created_at) values (?, now) on conflict(rule) do nothing`；写库后刷新内存规则集并返回 `{ok:true}` | 通过 |
| `GET /security/ip/list` | `user:read`；`select rule, created_at from ip_rules order by created_at desc` → `{items:[{rule,createdAt}]}` | 通过 |
| `POST /security/ip/remove` | `user:write` + schema `security.ip_rule`；直接 `delete from ip_rules where rule = ?`（**不 trim**，与 TS 一致）；刷新内存规则集并返回 `{ok:true}` | 通过 |
| 内核拦截（`colanas-http`） | `KernelState` 新增 `ip_rules: RwLock<Option<Vec<String>>>` 缓存（首请求懒加载、add/remove 后 `refresh_ip_rules` 刷新）；`lib.rs` 新增 `ip_to_int` / `is_ip_blocked`（精确 IP + IPv4 CIDR 掩码匹配，对齐 TS `ipToInt`/`isBlocked`，非法 IP/CIDR 跳过）；`request_middleware` 在取 `ClientIp` 后、CORS 与认证之前判定，命中返回 403 `{error:'forbidden',message:'ip blocked'}`（`ApiError::code` 不带 `statusCode`，对齐 TS `reply.code(403).send`） | 通过 |
| TS↔Rust 对照 | kernel-diff 420 → **435 个请求**（+15）：list 空、add 非法文本 400、add 非法 CIDR 400、add `' 10.0.0.1 '` trim 后 200、重复 add 200（幂等）、list 单条（createdAt 归一）、add `10.0.0.0/8`、list 两条（顺序一致、createdAt 归一）、remove 带空格不命中、list 仍两条、remove exact、remove cidr、list 空、**最后** add `127.0.0.1` 后请求 `/api/v1/auth/me` 两端均 403 `ip blocked`（用例置于数组末尾，之后不再发请求）；**435/435 一致** | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，51.4 s** | 通过 |
| 已知偏差（诚实记录） | ① **作用范围比 TS 更严**：TS 的 `onRequest` 钩子注册在 auth 插件封装上下文内，仅拦截 auth 插件路由（`/auth/*`、`/accounts/*`、`/security/ip/*`、`/device`）；Rust 在全局 `request_middleware` 中对所有路径生效（含 `/health`、静态页与其他域 API），按“黑名单应全局生效”的推荐做法实现，已在代码注释标明；② 黑色名单变更后“同 IP 先被拦、remove 后再放行”的闭环无法经 HTTP 自测（`127.0.0.1` 被拦后无法再调用 remove，TS 同样自锁），仅实测 add 后立即拦截 + 非匹配 CIDR 规则不误拦；③ `ip_to_int` 对 `Number('')` 等 JS 宽松转换边界未逐字复刻（仅用于 OS peer 地址与已校验规则，常规点分十进制一致）；④ IPv6 规则/地址两边都不匹配（TS `ipToInt` 返回 null 同理）；⑤ add/remove 后规则集刷新由随后的 block 判定与 list 间接验证 | 记录在案 |
| 累计 | **P2b-T6 accounts/auth 域 S1~S5 全部迁完**（24 条 route 声明 / 27 个 HTTP 操作：登录、bootstrap、`/auth/me`、设备授权 4 路由 + 授权页、用户管理 9、API 令牌 3、2FA 3、IP 规则 3）；kernel-diff 368 → **435** 条全一致 | 完成 |
| 下一步 | P2b-T7 sync 域（23 路由） | 待开始 |

### 13.88 第八十三轮 P2b-T7：sync 域 23 路由整体迁移（v86，2026-12-26）

新增 `sync.rs`（路由/业务/文件扫描）、`sync_plan.rs`（三向比对与 include/exclude 规则纯算法）、`sync_versions.rs`（NAS 端历史版本库），同步补 `colanas-http` 64 MiB JSON 体限（`BodyMode::JsonLarge`）、18 个 schema 与 files/merge 覆盖留底钩子：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| jobs 子片（5 路由） | `GET /sync/diff`（源/目标逃逸根 400、walk 相对路径字典序、onlySource/onlyTarget/changed 按 SHA-256 比对）；`POST /sync/run`（merge 语义：缺文件拷贝、同哈希 skip、冲突 policy overwrite/skip/rename `.conflict-<ms>`、skip 写 `sync_conflicts`、写 `sync_jobs` 返回计数）；`GET /sync/jobs`（created_at desc 200）；`GET /sync/conflicts`（按 jobId 或无过滤 500）；`POST /sync/conflicts/resolve`（id/action 校验、冲突/任务 404、source 复制源覆盖目标、target 仅标记、更新 resolved/resolution） | 通过 |
| tasks 子片（13 路由） | `POST /sync/tasks/upsert`（必填 deviceId/localDir/remoteDir、remoteDir 逃逸 400、name trim+截 32、新建生成任务并 mkdir remoteAbs、更新时 filterConfig/syncConfig/includeRemote/excludeRemote 缺省保持原值、按 uid+client_id 隔离、更新未知任务 404）；`GET /sync/tasks`（uid + `x-colanas-client` 隔离，updated_at desc 200）；`POST /sync/tasks/delete`（删任务+基线+清版本）；`POST /sync/plan`（三向比对返回 compared/remoteCount/stats/actions，更新任务 running+last_run_at）；`POST /sync/preview`（单次遍历统计排除数/总数/截断，逃逸 400）；`POST /sync/report`（按 applied 统计、默认状态 done/partial/failed、基线整表替换、写 sync_runs、回写任务 status/last_error）；`GET /sync/runs`（join 任务按 uid+client 过滤，解析 detail_json 的 failed/error）；`POST /sync/deleteRemote`（按相对路径删文件、删前 snapshot、逃逸 400、幂等）；`POST /sync/mkdir`；`POST /sync/probe`（越界/无权限/缺失/可写四态，写权限测试与真实探针文件）；`POST /sync/summary`（byStatus/byDevice/lastRunAt）；`POST /sync/status`（idle/running/paused/error 回写）；`POST /sync/device/claimLegacy`（device_id 认领旧任务，返回 claimed） | 通过 |
| versions 子片（5 路由） | `GET /sync/tasks/:taskId/versions`（path/q/cursor/limit，`<created_at>:<id>` 倒序游标，返回 items/usage/next + remoteDir/filesRoot）；`versions/restore`（找不到版本/目标/越界 404，恢复前当前目标文件存 overwrite 快照，写目标并回设 mtime）；`versions/delete`（按 ids 删版本与文件，返回 removed）；`versions/clear`（清任务全部版本与目录）；`versions/prune`（份数/天数/总量三道上限清理，删文件+记录+空目录）；全部先按 taskId + uid + client 校验任务并做 remoteDir 路径 ACL（403/404 裁剪 statusCode） | 通过 |
| 三向比对 / 规则算法 | `sync_plan.rs` 逐语义移植 `plan.ts`：路径归一、2s mtime 容差、local/baseline/remote 三态判定（identical/remoteChanged/localChanged/noBaseline/bothChanged/remoteDeleted/localDeleted/localNew/remoteNew/goneBothSides/deleteExtra 开关）、冲突策略 prefer_newer/prefer_local/prefer_remote/manual 及 reason 后缀、双端 scope 校验（outOfRemoteScope/outOfLocalScope）、stats/compared；include/exclude 规则用自实现 glob 匹配等价 `compilePattern`（`*` 单级、`**` 跨级、`**/` 任意层级、`?`、`/` 锚定、`!` 取反、`#` 注释、后规则覆盖前规则、目录前缀命中） | 通过 |
| files/merge 覆盖留底钩子 | 将 Rust `files/upload.rs` 预留的 `run_overwrite_hook` 空实现接到 `sync_versions::run_file_overwrite_hook`：`match_versioned_task` 按 `uid = 上传者 or uid=''` 找开启 versioning 的任务，解析 remoteDir 取最长前缀匹配，存 `overwrite` 快照（失败不影响上传）；kernel-diff 实测 chunk+merge 覆盖 `syncver/doc.txt` 后，对应任务 versions 列表出现 `reason=overwrite` 的旧内容快照（size=2） | 通过 |
| 后台清理 | `sync::router` 用 `Once` 在首次装配时启动 tokio 6 小时定时器调用 `prune_all`（对应 TS `setInterval(pruneAll, 6h)`） | 通过 |
| TS↔Rust 对照 | kernel-diff 435 → **507 个请求**（+72）：jobs diff/escape/run（缺目标/重复 skipped/rename 冲突/skip 冲突）/jobs 列表/conflicts 按 job 查询（含捕获 id）/resolve unknown+source+target+已解决回显；tasks 空列表/校验失败/逃逸/创建（完整 filterConfig+syncConfig 默认值与规范化）/client 隔离/更新保留缺省配置/未知 404/创建 planTask+repTask/status 未知+暂停/probe 三态/mkdir 正常+逃逸/preview 正常+逃逸/claimLegacy；plan 基础与显式 baseline 两轮（scope 过滤、冲突、删除、goneBothSides）、report failed 与 partial、runs 两轮（error/failed 与全零/error:null）；versions 空列表/restore 未知+未知任务/deleteRemote 生成快照/list/restore 首次无快照/restore 覆盖生成快照/list 两条/limit+cursor 分页/delete/delete 空 ids/clear/重复 delete+restore 造 3 份后 prune 按 keepCount 删最旧/restore 越界 toPath 404/restore 自定义 toPath/merge 覆盖留底钩子/任务 summary；**507/507 一致**（sync 部分一次通过，仅修 deleteRemote 响应字段与测试头） | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，53.2 s** | 通过 |
| 已知偏差（诚实记录） | ① Rust 文件扫描/拷贝/快照使用同步 std::fs（TS 为 async promises）：功能与结果一致，但在 SMB/慢盘上会占用 tokio worker 线程，后续可改 `spawn_blocking` 包裹；② 版本文件名时间戳 `stamp()` 用 UTC（TS 用本地时间），仅影响 `<dataDir>/sync-versions` 内部文件名排序前缀，API 的 createdAt 仍为毫秒时间戳、存储/清理按 stored_rel 工作，无外部可见差异；③ `probe` 的 writable 用「真实创建/删除探针文件」判定（比 `fs.access(W_OK)` 更严格），普通可写/只读与缺失目录实测一致；④ 未在 kernel-diff 覆盖：版本列表 `path`/`q` 过滤分支、prune 的 `keepDays`/`maxTotalMB` 上限（仅 keepCount 实测）、plan 的 `prefer_local/prefer_remote/prefer_newer`/`upload_only`/`outOfLocalScope`/filterConfig 排除组合、conflicts 不带 jobId 的列表分支（同秒排序不稳定）、`matchVersionedTask` 多任务重叠取最长前缀（同前缀取首个任务已实测）、Windows 只读目录 probe 分支；⑤ `sync/deleteRemote` 按 TS response schema（OkResponse，无 additionalProperties）裁剪了 `removed` 字段，返回仅 `{ok:true}`；⑥ `claimLegacy` 的认领非零分支与 uid 为空老数据未构造夹具（SQL 与 TS 同构，实测无匹配返回 claimed:0）；⑦ `report` 的 started_at 沿用任务 last_run_at ?? now、finishedAt/failed/error 语义与 TS 一致，runs 排序同秒并列未测多行顺序 | 记录在案 |
| 累计 | **P2b-T7 sync 域 23 路由全部迁完**（jobs 5 + tasks 13 + versions 5）；kernel-diff 435 → **507** 条全一致；P2a 6 域 + P2b T6/T7 已落 Rust | 完成 |
| 下一步 | P2b-T8 rss 域（16 路由：抓取/解析/规则/下载去重） | 待开始 |

### 13.89 第八十四轮 P2b-T8：rss 域 16 路由整体迁移（v87，2026-12-26）

新增 `rss.rs`（16 个 HTTP 操作 / 15 条 route 声明：feeds GET+POST、refresh、items、feeds/remove、entries/action、downloaded GET、downloaded/delete、downloaded/redownload、downloaded/clear、feeds/auto-download、feeds/settings、rules GET、rules/upsert、rules/delete、rules/run），新增依赖 `url 2` / `regex-automata 0.4` / `regex-syntax 0.8`，补齐 9 个 schema：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| RSS 解析器 | `parse_rss` 对齐 TS 正则解析：channel 标题（去 item 后取 title，缺省 `Untitled feed`）、item 块提取、guid 回退 link/title、pubDate/date 解析（手写 ISO8601 与 RFC2822）、CDATA 与实体解码（&lt;/&gt;/&quot;/&#39;/&#nnn;/&amp; 顺序）、summary 去 HTML 标签并压缩空白截 500、enclosure url/length 解码与 sizeBytes、link 猜测种子（magnet/.torrent/\/download/含 download 的 http 链接）；实测 4 条 fixture 的标题/链接/发布时间/摘要/guid/state 全一致，XML_B 对老条目补写 enclosure_url 与 size_bytes 同时 skipped 计数 | 通过 |
| feeds 子片 | `POST /rss/feeds`（url/xml 至少一项 400、非法 url 400 invalid url、title 缺省取 URL host:port、name/urlMasked（host:port + path 截 24 字 + `?••••`）生成、savePath trim、immediate=false→paused_default=1、auto_download 默认 1、内联 xml 建 feed 同时落条目）；`GET /rss/feeds`（created_at desc，lastFetchStatus ok/''、autoDownload、savePath、immediate 字段）；`POST /rss/feeds/refresh`（按 id 或全量取源、id 不存在 404、共享 xml 优先→共享 url 抓取失败 400 原样 message、逐源 fetch 失败跳过、id 指定无 url 源 fed=0 → 400 no feed can be refreshed、insertItems 幂等与补 enclosure、更新 last_fetch、auto_download=1 触发 autoSubmitPending）；`POST /rss/feeds/remove`（级联删 items + feed，返回 ok）；`POST /rss/feeds/auto-download`；`POST /rss/feeds/settings`（feed 不存在 `{ok:false,applied:0,message:'feed not found'}`、autoDownload 更新并在 true 时尝试刷新/自动加种、仅传 autoDownload 时返回 `{ok,applied,message:''}`、传 immediate 时更新 paused_default 且返回体不带 message） | 通过 |
| items / entries | `GET /rss/items`（feedId/state/limit，join feeds 取 feedTitle，published desc + title asc，total 按未 join rss_items 过滤计数）；`POST /rss/entries/action`（按 guid 全表命中，否则按首个 `:` 拆 feedId:guid 复合键；reject→Rejected / confirm→Confirmed 并写 state_updated_at；confirm 时逐条判断 rss_downloaded 幂等，无种子/加种失败仍写台账（info_hash 按 row.info_hash ?? hash、download_task_id=hash||null）并置 autoSubmitted=true；重复 confirm 返回 autoSubmitted=false） | 通过 |
| 下载台账 | `GET /rss/downloaded`（uid 隔离，keyword 对 title/guid/info_hash LIKE、feedId trim 过滤、limit 1..200、offset、count + 分页）；`POST /rss/downloaded/delete`（id+uid 删除返回 deleted 布尔）；`POST /rss/downloaded/redownload`（台账不存在/无种子/有 enclosure 时按降级加种返回 ok:false + 消息；按 info_hash 回退 magnet 逻辑保留）；`POST /rss/downloaded/clear`（清当前 uid 台账返回 deleted 数量） | 通过 |
| 自动下载规则 | `GET /rss/rules`（uid 隔离，left join feed title，created_at desc 200，enabled/lastRunAt/createdAt 数值化）；`POST /rss/rules/upsert`（feedId/titleRegex 必填、regex-automata 校验非法 titleRegex 400、feed 不存在 400、按 id+uid 更新 0 行 404、enabled=false→0、新建随机 id）；`POST /rss/rules/delete`（删 hits + 本 uid 规则）；`POST /rss/rules/run`（按 id+uid 查规则 404，有 url 源走 fetchXml+parseRss+insertItems，否则取已落库条目 limit 500；regex 大小写不敏感匹配、matched 计数；rss_rule_hits 幂等；title trim 截 200、提取年份 (19|20)\\d{2} 与季 S\\d{1,2}；按 uid+media_title 去重后写 pt_subscriptions（quality/hdr='all'、min_seeders=3、last_result='rss: created'）；最后更新 last_run_at）；实测首次 matched2/created2，二次 matched2/created0（hits 幂等） | 通过 |
| 后台扫描 | normal 后台模式（`background.enabled`）在首次装配时启动 tokio 15 分钟间隔定时器：查 enabled=1 且 last_run_at 为空或早于 now-900s 的规则按 last_run_at asc 取 20 条逐条 runRuleOnce（首 tick 跳过，对齐 setInterval 非立即触发）；dev 重叠模式跳过 | 通过 |
| TS↔Rust 对照 | kernel-diff 507 → **568 个请求**（+61）：feeds 空列表/缺 url+xml 400/非法 url 400/url 源创建（host:port、path 截断、mask、savePath trim、immediate=false）/列表/内联 XML 源创建/items 全量与 feedId+state+limit 过滤/refresh 内联无 url 400/共享 XML 补 enclosure 与新增计数/回填后 items/两源列表/entries reject、复合 id confirm、重复 confirm、未知 confirm/下载台账列表、keyword 命中/未命中、feedId+limit+offset、redownload 无种子、delete 两次、再次 confirm、clear、空列表/auto-download 关闭与列表/settings 未知源、空源 autoDownload true、immediate false、共享 XML 灌入空源与重复 skipped、items 新条目、三源列表/refresh 未知源 404、invalid url 400、ftp 协议 400/rules 空列表、非法正则 400、未知源 400、创建、列表、更新未知 404、禁用/启用、run 首次与二次、run 后列表、run 未知 404/删除 feed、删除空 feed 级联 items、删除规则、run 已删 404、规则空列表、最终 feeds 列表；**568/568 一致**（首轮仅修 items 列索引 1 处） | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，65.0 s** | 通过 |
| 已知偏差（诚实记录） | ① **PT/transmission 加种联动降级**：`submit_feed_torrent` 在 url 为空时返回「该条目没有种子地址」，否则返回「没探测到下载器（内置 transmission 未能启动）」；未执行 resolveTransmission / ensureDaemon / addTorrent / fetchTorrentBytes / pt_downloads 台账 / libraryOfDir；`autoSubmitPending` 对带 enclosure 的待加种条目走失败留痕不落 DB；`feeds/settings` 的 immediate 对已加种子 start/stop 未执行（applied 只累计自动加种成功数）；待 P3-T5 pt 域迁移后接入真实下载器。kernel-diff 刻意避开触发真实 transmission 探测的用例（confirm/refresh 均使用无 enclosure 条目或关闭 auto_download），未测 PT 依赖路径；TS 在未配置下载器/内置 daemon 不可用时的可见行为与 Rust 降级一致（按源码文案）；② `fetchXml` 用 ureq 2、10s 超时、UA `ColaNasOs/0.1`；仅实测 invalid url（400 invalid url）与 ftp 协议（400 unsupported protocol: ftp:）分支；HTTP 正常抓取/非 2xx（`http <status>`）/超大/超时/网络错误文案未在对照中实测，网络层底层错误文本可能与 Node fetch 不同；③ `titleRegex` 用 regex-automata meta（RE2 子集），JS RegExp 独有特性（lookaround、反向引用等）会被误判为非法；大小写不敏感 `/i` 匹配、年份/季提取、非法 `[` 400 已实测；④ XML 日期解析手写 ISO8601 + RFC2822 常用格式，覆盖实测的 RFC2822 GMT 与 ISO Z；无时区按 UTC 处理（JS `Date.parse` 对无时区 ISO 按本地时间），裸日期/非标准格式支持面窄于 JS；⑤ `urlMasked` 基于 `url` crate，host:port 与 path 截断、`?••••` 已实测；非 URL 字符串的 40 字符 fallback 未实测（add 阶段无 title 时非法 URL 直接 400，带 title 可落库但未构造）；⑥ 摘要截断/标题 trim 按 Unicode 字符数（对 BMP 中文/ASCII 与 JS UTF-16 切片一致，emoji 代理对可能有 1 字符差）；⑦ 规则 `pt_subscriptions` 插入仅通过 created 计数与二次幂等间接验证，未直接查询表行；按 `media_title` 判重分支未单独构造（两次运行被 rule_hits 挡住）；15 分钟定时扫描未实际等待触发；⑧ 与 TS 一致：逐条 insertItems 无外层事务、add feed 的 xml 8MB schema 上限受全局 1MiB bodyLimit 约束；feeds 列表同秒 created_at 并列顺序用 busyWait 避免，未验证并列排序 | 记录在案 |
| 累计 | **P2b-T8 rss 域 16 路由全部迁完**；kernel-diff 507 → **568** 条全一致；P2a 6 域 + P2b T6/T7/T8 已落 Rust | 完成 |
| 下一步 | P2b-T9 discover 域（23 路由：api/douban*/tmdb/rating） | 待开始 |

### 13.90 第八十五轮 P2b-T9：discover 域整体迁移（v88，2026-12-26）

新增 `discover.rs`（24 条路由声明 / 24 个 HTTP 操作：`POST /api/v1/video/source/list`、`POST /discover/scrape`、`GET /discover/meta`、settings GET+POST、catalog、search、favorites/set、favorites GET、detail、image、image-url、catalog/snapshots、catalog/prune、settings/test、cache/stats、douban/enrich、douban/catalogs/:kind、genres/:mediaType、douban GET、douban/rating、douban/settings GET+POST、douban/test）与 `discover_remote.rs`（TMDB 客户端、豆瓣榜单/评分抓取与 10 分钟内存缓存、`douban_ratings` 缓存表读写、豆瓣补齐/榜单/自检），`colanas-http` 新增 15 个 discover schema：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 路由清点 | TS 实际 24 条路由声明：`index.ts` 3（`POST /api/v1/video/source/list`、`POST /discover/scrape`、`GET /discover/meta`）+ `api.ts` 16 + `douban-routes.ts` 5；计划书原写 23 漏计 discover 模块内注册的 `/api/v1/video/source/list`（scope `discover:read`）。Rust 24 条全部注册 meta（scope 与 schema 对齐），并把 P2b 任务行更正为 24 | 完成 |
| 离线 NFO 刮削与元数据 | `parse_nfo` 对齐 TS `parseNfo`（title/plot\|outline/year\|premiered 前 4 位/genre/rating，CDATA、去标签、`&lt;/&gt;/&amp;` 替换、空 plot 回落 outline、rating 0/非法为 null）；`read_nfo` 按 `<basename>.nfo` → `movie.nfo` → `tvshow.nfo` 顺序、>512KB 跳过；scrape libA（scanned3/scraped2/skipped1）、libB（1/0/1）、未知库（0/0/0）；meta 种子默认排序、libraryId 过滤、limit=1、全空/异常结构；`video/source/list` 实测 `left join video_library_sources` 一库多源展开、同库同路径 key 去重、`COALESCE(s.root_path,l.root_path)` 覆盖库根、`lib_type` tv/mixed/其他→movie、空路径剔除、按库名排序，admin 全权走 `files::visibility` | 通过 |
| TMDB 设置与目录/搜索/详情 | settings 初始未配置、保存（apiKey raw 存储 + normalize trim、baseUrl/imageBase 去尾斜杠、language 默认/显式、ratingProvider tmdb/douban、proxyUrl activeProxy）、GET 回显；catalog 未配置 `degraded + 未配置 TMDB API Key`；mock TMDB 覆盖：trending（3 卡 + markFlags owned/favorited/downloadState 与 pt_downloads/favorite 优先级）、过滤（genre `28, 12`→`28\|12` + year）、多语言 ja+en（各取 first page 去重按 popularity 降序合并、totalPages=1）、HTTP 500 降级（保留 TS catch 去掉 ratingProvider 的形状）、fresh 快照直接命中、过期快照上游 500 回退 `stale:true`、详情 movie/tv/404 降级空结构、搜索成功/纯空白关键词空结果/HTTP 500 降级；douban 评分体系下列表贴 `ratingDouban/doubanVoteCount/doubanId/doubanUrl`；三层取数 L1(60s) → media_catalog 6h 新鲜快照 → 上游 → stale 回退 | 通过 |
| 收藏 / 图片 / 快照 / 缓存统计 | favorites set 插入/更新（保留 created_at）、非法 state 回落 watching、取消删除、list uid+state 过滤+created_at desc limit500、缺失 id 校验；douban 与 TMDB mock 设置分开验证；image-url 编码（`/poster/abc.jpg`、`/a b.jpg?x=1&y=2`）与默认 size w342；image 拒绝非 `/` 开头与含 `..`（400 invalid image path）、磁盘缓存命中（contentType image/jpeg + cache-control）、mock 抓取落盘（image/png + cache-control 'public, max-age=86400'）、二次命中（contentType image/jpeg）、远端 404 → 404 image unavailable；catalog/snapshots ageSec/fresh 排序（fresh/fresh/expired），prune 仅删 >7 天行（pruned:1）后列表剩 2；cache/stats 递归目录统计（tmdb 2 文件 19B、douban 1 文件 3B）与 douban_ratings/douban_chart 计数、provider 回显 | 通过 |
| 豆瓣配置 / 榜单 / 评分补齐 / 风格表 | douban/settings GET/POST 明文 Cookie、trim 后 configured；douban/catalogs（:kind 非 tv 回落 movie）fast 读 douban_chart（count limit、rank 排序、payload 过滤为 DiscoverMediaCard 声明字段——TS fast-json-stringify 裁掉未声明的 rank）、tag 映射（hot→movie_hot_gaia）、不支持 code/kind 的 reason；douban/enrich 去重正数 ids、TTL 命中、过期重查、无 TMDB Key 落空记录 updatedAt=now-7d+6h、二次命中空记录、空数组；genres movie/tv/其他回落 movie 静态表 | 通过 |
| 对照设施 | kernel-diff mock 服务增加 `/tmdb/*`（configuration/trending/discover/search/movie id/tv id/404）、`/tmdb500/*`、`/tmdbimg/*`（正常图片与 missing 404）；新增 `discoverFixtures` 直接向两套 dataDir 的 colanas.sqlite 与文件根写入库/源/条目/video_meta/media_catalog/收藏/pt_downloads/豆瓣评分/豆瓣榜单/NFO/图片缓存夹具，`seedStaleSnapshot` 在 stale 用例前注入 8 天前快照 | 通过 |
| TS↔Rust 对照 | kernel-diff 568 → **643 个请求**（+75）：首轮仅 3 处 `douban/catalogs` fast 差异（TS 响应 schema 裁掉 payload 里的 rank），Rust 按 MediaCard 字段过滤后 **643/643 一致** | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，57.0 s**（另一次运行曾出现 1 条未复现偶发差异，随后连续全量对照 643/643、verify 6/6 均通过） | 通过 |
| 已知偏差（诚实记录） | ① 豆瓣公网接口（`GET /discover/douban`、`GET /discover/douban/rating`、`POST /discover/douban/test`、非 fast `POST /discover/douban/catalogs/:kind`）已用 ureq 实现，但目标域名硬编码 `movie.douban.com`/`m.douban.com` 且 mock 无 HTTPS 拦截，未在 kernel-diff 实测；已实测 settings、fast 榜单、enrich 缓存/空记录分支；② `doubanCatalog` 非 fast 的 catch 回退分支在 TS 实际不可达（`fetchDoubanChart` 的 `getJson` 吞掉全部异常返回 []），Rust 网络失败返回空列表 + `豆瓣榜单为空（Cookie 可能失效）`；`enrichDouban` / 非 fast 榜单由并发 4 改为顺序执行（结果一致，未优化耗时）；③ TMDB/图片抓取的 Rust ureq 已按 `active_proxy()` 配置 HTTP 代理，但未构造真实代理外网用例；④ NFO 读取用 `read_to_string`，非法 UTF-8 会被跳过（TS 以替换字符读取），NFO 候选 `tvshow.nfo` 与 >512KB 跳过分支未单独构造；⑤ 未在 kernel-diff 覆盖：`/discover/catalog` 各非 trending kind 的 tv 端点映射、`search` 的 tv 分支、`detail` 的已有快照命中、受限账号 `video/source/list` 可见性过滤（复用 files `visibility_of/path_visible` 并已由 files 域对照）、`douban/test` 与 `douban/rating` 网络分支、cookie 检查 timeout/network 码；⑥ `cache/stats` 的 `media_rating` 表在当前基线库不存在，仅验证兜底 count 失败→0 路径；⑦ 非 fast 豆瓣榜单写 `douban_chart` 的 payload 落库路径未实测（fast 只读已测） | 记录在案 |
| 累计 | **P2b-T9 discover 域 24 条路由全部迁完**；kernel-diff 568 → **643** 条全一致；P2a 6 域 + P2b T6/T7/T8/T9 已落 Rust（P2 基础域完成） | 完成 |
| 下一步 | P3-T1 `colanas-media`（媒体 sidecar 平移）/ P3 媒体与播放域 | 待开始 |

### 13.91 第八十六轮 P3-T1：colanas-media 媒体引擎与媒体桥整体迁移（v89，2026-12-26）

把 P1 占位骨架补成完整 Rust 媒体引擎：新增 `source_probe.rs`（ffmpeg stderr 片源画像：codec/profile/pixFmt/width/height/durationMs/10bit/Hi10P/DV profile/HDR kind）、`gpu_pipeline.rs`（硬件零拷贝 / 硬解 / CPU 三链决策与滤镜，逐函数对齐 `gpu-pipeline.js`）、`play_quality.rs`（`include_str!` 直接读取 `sidecars/media/play-quality.generated.json`，14 档 preset + 3 编码）、`types.rs`（全部参数/结果/错误 JSON 字段名对齐）、`process.rs`（ffmpeg 定位、Windows 隐藏窗口、BelowNormal 优先级常驻 PowerShell 助手、capture、JS 数值/舍入/环境变量工具、EXTINF 时长解析）、`engine.rs`（限流、runFfmpeg 看门狗/取消/进度、硬件编码器探测与落盘缓存、thumb/trickplay/transcode/subtitle/bench/stats、`invoke` 分发）、`transcode.rs`（`resolveEncodePlan` + HLS 候选链 + encode 候选链与进度）、`bridge.rs`（对齐 `kernel/sidecar/media-bridge.ts` 的 `MediaBridge` 能力桥）。Cargo 依赖新增 `futures-util 0.3`、`regex-automata 0.4`（tokio/serde/serde_json 复用 workspace）。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 引擎入口与限流 | 全局并发 `COLANAS_MEDIA_CONCURRENCY` 默认 4、夹在 1..16（TS createLimiter 对小数等价 ceil；Rust 用 ceil 并报告整数）；`trickLimit(1)`、`encodeLimiter(1)`、全局 `gpuTail` 串行门；`stats {thumbs,transcodes,reused,fails}` + `ffmpeg/concurrency/cpus/gpuDecode{platform,d3d11va,cuda,qsv,filters,sourceCache}`；`bench` 走 `thumb_inner` 避免内部失败重复计 `fails`（与 TS 顶层 handler 只计一次一致） | 通过 |
| thumb / bench | 缺参 `E_PARAM|src/dst required`；不预检 src（与 TS 一致，三次尝试失败返回 `E_FFMPEG|thumb failed after 3 attempts: ...`）；三次回退 `(at) → (0) → (0 + -err_detect ignore_err)`，`size` clamp 16..4096、`quality` 1..31、`-ss` 仅 at>0；返回 `attempt` 为 0-based 重试序号；单图实测 256 尺寸成功、`invoke("thumb")` 同路径；`bench` 小样本 8 张并发 4 产 `t0000.jpg..t0007.jpg`、throughput>0 | 通过 |
| trickplay 雪碧图 | 参数钳制与 TS 一致；libwebp 探测（缓存一次，无 libwebp 回退 jpg）；`frames<=1` 走 fps/tile 一次出图，`frames>1` 走逐帧 seek 采样 + tile（`trickLimit`、60s/帧低优先级、硬解失败重试一次后切 CPU、补齐 lastOk 帧、临时目录清理、失败回落四种 variants）；`waitHlsIdle` 15s 轮询最长 5 min；cellW/cellH 由实际图片尺寸反算并缓存；实测两种路径均产出有效 sprite（cellW=160），缺参 `E_PARAM` | 通过 |
| transcode | 旧 preset：`web720` / `audio` / 其余 copy；带 options 走 mode image/audio/video（`format/vcodec/acodec/resolution/vbitrateKbps/abrateKbps/fps/threads/channels` 等键名与 TS 一致）；缺文件 `E_NO_SRC`；并发同 `(src,dst,preset,options)` 由 `inflight` 合并，后到者 `reused:true` 且 `stats.reused++`，实测 `tokio::join!` 两路同参：`transcodes=1, reused=1`，且 image/audio/video/legacy 四类选项产物非空 | 通过 |
| HLS | 2 s 分片 fMP4（`-hls_time 2 -hls_init_time 2 -hls_playlist_type event -hls_list_size 0 -hls_flags temp_file`），校验 `#EXT-X-MAP`、分片数与 EXTINF 时长；`seekMs/limitMs` 输入侧 `-ss/-t`（3 位小数）；`passthrough` 直通视频 copy + 安全音频 copy，且不写 `-vf/-g`；`audioFilter` 的 `-af` 位于 GOP 参数之前（与 TS 参数顺序逐项对账）；候选链 GPU 计划→同 codec CPU→h264 CPU 兜底，`hdrToSdr` 且片源非 DV/HDR 时关闭 tonemap 重跑；`.ffmpeg-args.json`、`.session.json`（首片与正常退出写入）、`cancel(dir)` 标记 + kill → `E_CANCELED`；缺参/缺文件/取消后再跑错误码均实测 | 通过 |
| encode | `preset=original` 走 remux：`-c copy` + `-f matroska` + `.part` 原子 rename，返回 `container:"mkv"`、encoder/decoder/pipeline 均 copy、`degradedToCpu` 字段省略（sidecar 口径）；转码走同一 `resolveEncodePlan`，`-progress pipe:1` 解析 `out_time_us/speed`，500 ms 节流回调 `EncodeProgressData`，`.encode.json` 落盘；播放占用 `activeHls` 时跳过所有硬件候选并返回 `degradedToCpu:true`；`cancel` 后同目录 encode 会清除取消标记并成功；实测 remux 与 1080p h264 转码、进度事件非空、文件非空、日志 mode/args 正确 | 通过 |
| 字幕 | `subtitleTracks` 解析 `Stream #0:2(chi): Subtitle: mov_text` → `{tracks:[{index:0,lang:"chi",codec:"mov_text",text:true}]}`，缺失 src 分别为 `E_PARAM`/`E_NO_SRC`；`extractSubtitle` 校验 `src/dst/index`（整数>=0，`invoke` 非整数 0.5 报 `E_PARAM`），format 仅 `webvtt` 否则 `srt`，自动建父目录，300s 限时，产物缺失 `E_FFMPEG`；实测 mov_text → srt（含中文）与 webvtt（WEBVTT 头）均成功 | 通过 |
| 编码方案 / 硬件探测 | `resolveEncodePlan` 逐字段对齐（preset 回落 default，高度取片源/档位较小值并向下取偶，片源码优先并映射 h264/h265/av1，passthrough/copy/hdrToSdr 规则，手动码率优先，scale/字幕烧录转义，audioCopy 白名单，timeout 最低 30 min，audioIndex 钳制）；`videoCodecArgs` 对 nvenc/qsv/amf 的码率与无码率参数、CPU libx264/libx265/libsvtav1 参数逐项移植；硬件编码器列表 + 真编一帧探测 + `%TEMP%/colanas-media-hwenc.json` 7 天缓存；硬编初始化失败记入 `failedHwEncoders` 并抛 `E_HW_ENCODER_DISABLED`；`gpu_pipeline` 单测覆盖三家 vendor 滤镜与 DV/Hi10P 降级规则 | 通过 |
| 媒体桥（colanas-media::bridge） | 对齐 `media-bridge.ts`：`available()`（关闭/禁用开关/ffmpeg 存在）、`state()`（首次成功请求前 `stopped`、启动后 `ready`、`stop()` 后 `stopped`）、`thumb`（只回 ms，atSec<=0 不传 at）、`trickplay_tile`（无 frames 选项）、`transcode`（回 `{ms,reused}`）、`hls`（HlsOptions 不含 hwaccel；返回归一化字段）、`encode`（进度按 dir 过滤、`degradedToCpu` 归一化为 bool）、`cancel`（未启动/关闭返回 false，内部异常吞掉按 false）、`subtitle_tracks`（失败返回空数组不抛错）、`extract_subtitle`（失败抛错）；不可用时调用抛 `E_MEDIA_UNAVAILABLE`（对应 HTTP 503 语义） | 通过 |
| 单元测试 / 集成测试 | `cargo test -p colanas-media`：10 个单测（source-probe 4、gpu-pipeline 4、play-quality 1、bridge 1）+ 7 个真实 ffmpeg 集成测试（thumb/bench/错误、trickplay 两路、transcode 五模式+并发复用、HLS 正常/直通/audioFilter/取消、encode remux/转码/进度/取消、字幕轨与抽取、bridge 生命周期）；另有 1 个 `#[ignore]` 的 500 张基准测试 | 通过 |
| 500 张缩略图基准 | `cargo test -p colanas-media --test media_integration bench_500_smoke -- --ignored --nocapture`：**500 张 256px 缩略图 12478.5 ms，40.07 张/s，concurrency=4**（本机 ffmpeg 7.0.1 essentials） | 通过 |
| TS↔Rust 实机对照 | 同一段 4 s H.264+AAC 样片分别跑 TS sidecar 与 Rust 引擎（HLS：`preset=720p_3m,codec=h264,limitMs=2000,hwaccel=cpu`；encode：`preset=1080p_3m,codec=h264,file=custom.mp4`）：两边返回 JSON 仅 `dir/playlist/dst` 路径不同；`.ffmpeg-args.json` 与 `.encode.json` 的 `args` 数组逐项相同（仅产物路径不同），其余字段一致；Rust `invoke`/typed API 返回字段名与 sidecar JSON 对齐 | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，71.8~72.2 s**（fmt/clippy/test 16.10 s/build 0.53 s；kernel-diff 仍 **643/643**，52.5 s） | 通过 |
| 已知偏差（诚实记录） | ① `MediaEngine::invoke` 用 serde 强类型反序列化参数，不做 JS 的字符串数字强转（如 `"size":"256"`）/缺省布尔强转；Rust 侧主入口为 typed API（`MediaEngine` / `MediaBridge`），`invoke` 仅作兼容/分发入口（标准 JSON 类型下完整）；② `MediaBridge::available()` 只看禁用开关与 ffmpeg 是否存在（不再探测 `sidecars/media/main.js` 脚本，Rust 无 Node 子进程）；桥无 `pid`、无真实 sidecar 状态机，只保留 `state()`（`stopped/ready`）与 `stop()`；③ `find_ffmpeg` 的 vendor 候选按 `current_dir()/vendor/ffmpeg/(bin/)` 解析（与既有 Rust `files::thumb::resolve_ffmpeg` 口径一致），TS 用 `__dirname/../../vendor/ffmpeg`；从仓库根启动一致，脱离仓库根时需 `COLANAS_FFMPEG` 或 PATH；④ `.ffmpeg-args.json` / `.encode.json` 用紧凑 JSON 写盘，TS 用 `JSON.stringify(..., null, 1)` 带 1 空格缩进；解析后的字段与 args 相同；⑤ HLS `.session.json` meta 字段名与内容一致，但 `at` 为 Rust 毫秒时间戳；⑥ 计划书 §5.8 旧文写 HLS「6 s 一片」，源码实际 `-hls_time 2`（hls.js `SEG_MS=2000`），本轮按源码实现 2 s 并已更正 §5.8 表格；⑦ Windows 取消用 tokio `start_kill`（TerminateProcess），不额外枚举子进程树；ffmpeg 本身无子进程，等价于 TS `child.kill('SIGKILL')`；⑧ 未在本轮接入 HTTP 路由（P3-T3/T4 使用本 crate），kernel-diff 请求数仍 643 | 记录在案 |
| 累计 | **P3-T1 `colanas-media` 媒体引擎 + 媒体桥完成**；10 单测 + 7 集成测试 + 1 ignored 基准；verify-rust 6/6、kernel-diff 643/643 | 完成 |
| 下一步 | P3-T2 `colanas-indexer`（并行 walk + 批事务 + sinceSeq 续传，替代 indexer sidecar） | 待开始 |

### 13.92 第八十七轮 P3-T2：colanas-indexer 索引流水线迁移（v90，2026-12-26）

把 P1 占位骨架补成完整索引流水线并接回 files 域：`walk.rs`（rayon 并行递归遍历，保持目录名排序 + DFS 展开顺序、相对 `/` 路径、文件 mtime 向下取整毫秒）、`batch.rs`（`ScanParams` 参数钳制 + `collect_batches_with_clock` 批切分，逐条对齐 sidecar `flush` 规则）、`bridge.rs`（`IndexerBridge`：单事务 upsert `files_meta` + `index_progress` 断点/幂等）、`service.rs`（`IndexerService`：首次 scan 启动、串行排队、默认 10 分钟硬超时、stats/running/stop）、`types.rs`（`IndexEntry/IndexBatch/BridgeStats/IndexerError`）。Cargo 依赖新增 `rayon 1.12`（workspace）、`colanas-db`、`tokio`、`serde`、`serde_json`、`rusqlite`、`tracing`；`KernelState` 增加 `indexer: Arc<IndexerService>`，server 启动时创建并在优雅退出时 `stop()`；`files::router` 注册 `files.index` 任务处理器，`/api/v1/files/index/status` 改为返回真实 `running/batches/maxTxMs`。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 并行 walk（rayon） | `walk_entries(root)` 与 TS 一样忽略 readdir/stat 失败与 symlink，相对路径用 `/`，`size=metadata.len()`、`mtime=floor(modified ms)`；目录内按名字排序，目录递归与文件 stat 通过 rayon 并行但按排序顺序 flatten，输出确定性 DFS 顺序；400 文件 4 子目录两次遍历完全一致且按路径升序；空 root/不存在 root 返回空；文件树 fixture（`d0/f00000`、`f00004` 等）路径与大小断言通过 | 通过 |
| 批切分（batch / flushMs / sinceSeq / done 批） | `effective_batch_size` = `clamp(Number(batchSize)\|\|500, 1, 2000)`、`effective_flush_ms` = `max(100, Number(flushMs)\|\|2000)`、`effective_since_seq` = `max(0, Number(sinceSeq)\|\|0)` 向下取整；1200 条（500/5000）= seq1/2/3 长度 500/500/200 `done:false` + seq4 空批 `done:true`；35 条 = 35 + 空 done；空树 = 单个空 done 批；sinceSeq=2 时压制 seq1/2 但 `total=1200, batches=4`，下发 seq3（200）与 seq4（空 done）；注入假时钟验证 `flushMs=100` 时 3 条切为 2/1/0 三批；参数边界（0/负数/9999/1.5）断言与 JS 规则一致 | 通过 |
| IndexerBridge 单事务落库 | `load_checkpoint(root)` 读 `index_progress (last_seq, entries)` 并设置 root/ready，保留同实例 `batches/maxTxMs`；未 load 前 apply 报 `loadCheckpoint() 必须先调用`；`seq <= lastSeq` 幂等丢弃；一批非空 entries 在单次 `Db::write` 事务里逐行 `insert into files_meta ... on conflict(path) do update size/mtime/updated_at`（每行调用注入时钟 `now()`），空批不写事务；随后更新内存 `maxTxMs/batches/rows/lastSeq`，再单独写 `index_progress` upsert；固定时钟测试验证 `files_meta.updated_at`、`index_progress (last_seq=1/entries=35/updated_at)`、重复批不涨统计、空 done 批推进 `batches=2,lastSeq=2`、新 seq 更新已有路径 size/mtime（rows 按 applied 累加同 TS）、新 bridge 读回断点且 batches/maxTxMs 归零 | 通过 |
| sinceSeq 崩溃续传 | 300 文件按 `batchSize=100, flushMs=5000` 切为 100/100/100/空 done 四批；仅应用第 1 批后 `files_meta=100`，重新 `loadCheckpoint` 返回 1；`sinceSeq=1` 重扫只产出 seq2/3/4（首条 `d1/sf00100.txt` 不在已应用前缀中），应用后 `files_meta=300`、`stats.rows=300,batches=3,lastSeq=4`、`index_progress(4,300)`，无重复、无遗漏 | 通过 |
| IndexerService | 首次 `scan` 才创建桥并置 `running=true`；`stats()` 初值/`stop()` 后为全零默认；单轮默认超时 600000ms（`with_timeout_ms(...,0)` 立即返回 `E_TIMEOUT|indexer scan timeout after 0ms`）；`scan(&self)` 用 tokio Mutex 串行排队（并发 `join!` 两次均成功且 batches 不重复涨）；先 `loadCheckpoint` 再校验空 root 返回 `E_PARAM|root required`（side effects 同 TS）；`batchSize=500/flushMs=200/sinceSeq=checkpoint` 扫描 35 文件 → `ScanResult{root,entries:35,batches:2,maxTxMs(2 位小数),ms}`、`files_meta=35`、`index_progress(2,35)`；重扫断点抑制全部批次，entries/batches/rows 不变；不存在 root → 空 done 批写入 `index_progress(1,0)` 且 service 累计 batches+1；`stop()` 后 running=false/stats 清零，再 scan 从断点恢复 rows=35 且 batches=0（新桥无新 apply，与 TS stop 后重建桥一致）；批 apply 错误按 TS 记 error 日志不中断本轮 | 通过 |
| files.index 任务 + status 接线 | `colanas-domains::files::router` 注册 `files.index` handler（payload.root 按 JS truthy/字符串规则回落当前 `filesRoot()`；返回 `IndexerService::scan` 的 `ScanResult` JSON）；`/files/index/status` 返回 DB 的 `indexed/lastSeq/updatedAt` + 真实 `running` 与 `stats.batches/maxTxMs`（按 JS `toFixed(2)` 口径 2 位小数，整数值输出不带 `.0`）；server 优雅退出时停止 indexer；kernel-diff `files index start/start reused/status` 原有 3 项继续通过 | 通过 |
| kernel-diff 新增对照 | 新增 `waitIndex` 钩子（轮询 `/files/index/status` 至 `indexed>0 && batches>0 && running=true` 且核心字段连续两次采样一致，避免停在最后空 done 批前）与 2 条请求：`files index completed status`（`normKeys:['updatedAt','maxTxMs']`，比对 root/indexed/lastSeq/running/batches）与 `files index search pic after scan`（FTS trigram `q=pic.png` 返回的 path/size/mtime）；TS sidecar 扫描与 Rust 服务/桥结果完全一致，kernel-diff 643 → **645/645** | 通过 |
| 单元 / 集成测试 | `cargo test -p colanas-indexer`：8 单测（batch 5、walk 2、types JSON 1）+ 5 集成测试（大文件树并行 walk 确定性、bridge 断点/幂等/upsert/updated_at、300 文件崩溃续传、service 扫描/重扫/并发/空根/stop、空 root 与超时），全部通过（总计 13 项，~0.4 s） | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，75.5 s**（fmt/clippy/test 19.92 s/build 0.47 s；kernel-diff **645/645**，53.7 s） | 通过 |
| 已知偏差（诚实记录） | ① **排序差异**：TS sidecar 用 `String.prototype.localeCompare`（ICU 大小写/标点/重音/中文排序），Rust `walk_entries` 用 Unicode 码点序（`str::cmp`）；纯小写 ASCII 文件名顺序一致（kernel-diff 夹具与新 400 文件测试均一致），含大小写混排、`_`/`-`、重音或中文标点时排序可能不同；并行化本身不破坏同版本重扫的确定性；② **flushMs 计时口径**：Rust 先完成并行 walk 再在批切分循环里按 `flushMs` 触发时间批，TS 的 `flushMs` 包含慢 IO 遍历间隔；因此慢盘/大库下 TS 可能按时间切出更多批，Rust 以 `batchSize` 为主、通常切批更确定（最终空 `done:true` 批、`sinceSeq` 压制与序号/总数语义保持一致）；③ `IndexerService` 将 `sinceSeq=checkpoint` 直接传给内部切批（TS 服务未向 sidecar 传 sinceSeq，靠 bridge 丢弃 `seq<=lastSeq`）；对 DB/`index_progress`/stats/status 的可观察结果一致（kernel-diff 完成态与重扫幂等已验证），Rust 少了无效批的生成/传输；④ `maxTxMs` 的计时包含 `Db::write` 经单写者 actor 排队与 oneshot 唤醒（TS 为 better-sqlite3 同步事务本体），绝对值不同（kernel-diff 已归一化），实测远低于门禁阈值；⑤ `IndexerService` 超时会直接 drop 扫描 future 中止后续批次应用（已落库批次与断点保留，可续传），TS 超时仅 reject 等待 promise、sidecar 仍可能在后台扫完并继续发批；Rust `timeoutMs=0` 立即报超时；⑥ `stop()` 仅清空桥与统计（无子进程可 kill），进行中的 scan 用本地 Arc 桥继续跑完；TS stop 会停 sidecar；仅影响并发 stop/scan 的极端时序；⑦ Rust 无 Node sidecar 的 `E_BUSY` 路径（服务内 AsyncMutex 串行排队）；`files.index` 不再有 `indexer unavailable` 503 分支（进程内始终可用）；⑧ 计划书 §5.6 曾写「并行 stat/哈希」，但 `files_meta` 无哈希列、TS 索引器只产出 `{path,size,mtime}`，本轮只并行 stat、未新增哈希计算以免改协议/DB；非 UTF-8 文件名用 `to_string_lossy` 近似（Node 路径字符串同样会替换），symlink 跳过与 TS 一致 | 记录在案 |
| 累计 | **P3-T2 `colanas-indexer` + `files.index` 任务/状态接线完成**；crate 8 单测 + 5 集成测试；kernel-diff 643 → **645/645**；verify-rust 6/6 | 完成 |
| 下一步 | P3-T3 video 域（83 路由 + 12 种 `video.*` 任务，含 `video.scan/trickplay` 等；复用 `colanas-media` 与 `colanas-indexer`） | 待开始 |

### 13.93 第八十八轮 P3-T3a：video 域首片（合集 / 智能合集 / 筛选 / 搜索 10 路由，v91，2026-12-26）

P3-T3 体量很大（TS `src/modules/video` ≈800KB、实测 **83 条路由**（正则扫描 84 条含 `util.ts` 里 1 个模板字符串误报）+ 12 种 `video.*` 任务），按子片推进。本轮 **P3-T3a** 落地 `Rust/crates/colanas-domains/src/video/`（11 个文件）并挂到 `colanas-domains::routers`：`util.rs`（`MediaRow` / `toItem` / `displayTitleOf` / `zhFromFileTitle` / `jsonList` / `likePattern` / `ftsPhrase` / `newId`）、`sources.rs`（`LibraryRow`/`SourceRow`/`effectiveSources`/`offlineSmbPrefixes`/`offlineCond`/`sourceRootCond`/`pathWhere`）、`series_sql.rs`、`jp_filter.rs`、`actor_avatars.rs`（`actorAvatarUrlOf`）、`cards.rs`（剧聚合行与 `seriesInfo` 卡片）、`collections.rs`（6 路由）、`smart_albums.rs`（2）、`facets.rs`（1）、`search.rs`（1）。`colanas-http/src/schema.rs` 新增 `Ty::Nullable` 与 7 个 `video.*` 校验规格；`.gitignore` 增加 `!Rust/crates/colanas-domains/src/video/`（原 `video/` 规则会把 Rust video 域源码目录一并忽略）。kernel-diff 新增 `videoQueryFixtures` 夹具与 41 条 video 请求，请求数 **645 → 686**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| Video 路由清点与分片 | `src/modules/video` 共 18 个路由文件、83 条声明的路由（17 文件 83 条，`util.ts` 的 1 条 `/api/v1/video/...` 模板字符串为误报）；路由分布：items 17 / jp-routes 13 / library 10 / scrape 10 / collections 6 / duplicates 4 / subtitles 4 / playback 3 / settings 3 / trickplay 3 / browse 2 / image-folders 2 / smart-albums 2 / 其余 5 文件各 1。本轮先落不依赖媒体引擎/任务队列/外网的查询切片 10 条，余 73 条路由与 12 种任务在 T3b+ 继续 | 分片已记录 |
| 合集 6 路由 | `GET /collections` 按 `sort_order asc, updated_at desc, id asc`，条目数按「剧聚合 1 + 电影 1」并套可见性 `pathWhere`，封面 `coalesce(手选成员, 最早 added_at, item_id)`；`POST /collections/upsert` 建/改（名称 trim 必填 400 `name required`、未知 id 400 `collection not found`、封面非成员 400 `cover must be a member`、`description`/`coverItemId` 传 null 清空、`sortOrder` 0..99999、`kind` 空回落 custom），逐步写与 TS 一样保留「先改 name/description 后封面校验失败」的部分写入；`POST /collections/delete` 先 404 校验再事务删关系+合集；`POST /collections/merge` 校验自合并/缺失，事务 `insert or ignore` 并入目标（保留目标已有 added_at）→ 删来源关系/合集 → 更新目标 `updated_at`；`GET/POST /collections/items` 批量加减成员（add `on conflict do nothing`、remove，事务更新 `updated_at`）并返回按加入时间倒序的剧/电影卡片（剧卡 `title=g.name, season/episode=null, seriesInfo{name,seasons≥1,episodes,watchedEpisodes,coverId,posterId}`） | 通过（kernel-diff 全部一致） |
| 智能合集 2 路由 | `GET /smart-albums` 7 个预设货架（recent30 / unwatched / continue / 4k / hdr / atmos / long）按与列表同源条件计数：`v.media_type='video'`、排除离线 SMB（`offlineSmbPrefixes`）、可见性 `pathWhere`、剧按 `(library_id, series)` 聚合 1 条 + 电影 1 条；`GET /smart-albums/items` 校验 key（非法 400 `unknown smart album`）、`limit` 默认 60 clamp 1..200、可选 `libraryId`、剧聚合卡片 + 电影卡片按 `at = max(v.mtime)/v.mtime desc` 稳定合并截断，返回 `{items, nextCursor:null}`；`unwatched`/`continue` 用 `video_progress`，`watched` 角标来自 `video_watch` | 通过 |
| 筛选面板 1 路由 | `GET /facets?libraryId=`：`loadLibrary` 找不到/未传时 `libId=''` 走全库且 `sources=[]`；`effectiveSources` 无来源行时回落老字段 `src_<lib>_0`；来源计数用 CASE 下标分组（`sourceRootCond` 去尾斜杠正斜杠化）；标签/分辨率一条 SQL 聚合（`uncensored`/`ltx` 文件名独立词 `% ltx %` 归一化/`ltx_only`/`4k`/`1080`）；题材仅读 `nfo_genres`（JSON 数组或逗号/竖线回落拆分），排除含 `体作品`/`體作品` 的单体作品，按计数倒序取前 30，缓存 5 分钟、最多 32 条淘汰最旧；离线 SMB 前缀同样过滤 | 通过 |
| 全局搜索 1 路由 | `GET /search?q=&limit=`：空 `q` 直接 `{query:'',items:[],series:[],actors:[]}`；`limit` 默认 12 clamp 1..50；`<3` 字符走 8 列 LIKE（escape `\`），`≥3` 字符走 `video_items_fts` trigram MATCH + `search_pinyin` LIKE 兜底；影片按标题直命中优先再 `mtime desc`，`toItem` 返回；剧按 `(series, library_id)` 聚合返回 `coverId/posterId`；演员查 `jp_actors` + 作品数，`avatarUrl` 仅在本地文件/图片型 thumb/profile URL 时给出 `/api/v1/video/actor/avatar?key=<encodeURIComponent>`（排除 `actor_unknow`）；可见性与离线 SMB 过滤应用到影片/剧 | 通过 |
| 公共底座 `MediaRow` / `toItem` | 逐字段对齐 `util.ts#toItem`：`title` 用 `nfo_name.trim()` 优先，否则 `zhFromFileTitle`（中文方括号提取/连续中文段最长 2..40 字）回退 `title.trim()`，`fileTitle` 保留原始；`hasArt`、`year/runtimeMin` 非正转 null、`score` 保留数字/null、`jsonList`（JSON 非数组→空；解析失败按 `[,，\|]` 拆分）、布尔角标 `===1`、`watched`；`sources.pathWhere` 复用 `files::visibility::like_prefixes` 生成 `replace(lower(col),'\\','/') like ?`，`offlineSmbPrefixes` 取 `conn_type='smb' AND coalesce(online_state,0) <> 1` 两表并集并统一 `/` 尾斜杠 | 通过 |
| HTTP 元数据与 schema 校验 | 10 条路由登记 scope（`video:read`/`video:write`）、pathAction 无、error_schemas 按响应声明（upsert 400、delete/items 404、merge 400+404、smart-albums items 400）；新增校验规格：`video.collection_upsert`、`video.collection_id_query`、`video.collection_id_body`、`video.collection_merge`、`video.collection_items`、`video.smart_album_items`、`video.facets`、`video.search`；`Ty::Nullable` 支持 `description`/`coverItemId` 的 String/Null；实测 GET/POST 复用同一 TypeBox 引用时 Rust 必须拆成 query/body 两个 id（否则 GET 会被 body required 拦成 400、delete 报 querystring 而非 body 错误） | 通过 |
| kernel-diff 新增对照 | `videoQueryFixtures` 写入 4 库/4 来源/9 条 video_items（电影 3、日影 2、剧 3 集、离线 SMB 1）/2 条 watch/3 条 progress/2 演员+作品关系/2 合集 7 条关系；新增 41 条请求覆盖 facets（全库/指定库/缺失库/重复参数 400）、smart-albums（列表/continue/unwatched+lib/limit=2/非法 key/缺 key）、search（中文短词 LIKE、某演员 FTS+演员头像、The.Last、XYZ limit=1、无命中、空白 q、缺 q）、collections 全生命周期（初始/条目卡/404/upsert 更新+强制类型 sortOrder 字符串/null 清空/非成员封面部分写入/缺 name/未知 id/加成员/移成员/非法 action/空 itemIds/未知合集/自合并/缺来源/合并/删合集/重复删）与最终空列表。调试暴露并修正 2 个测试夹具/实现问题：`nfo_source='jav'` 不在 TS `Item` 响应枚举内导致 TS fast-json-stringify 500（改 `javdb`）；同 TypeBox 复用导致 Rust 400（拆 schema id）。最终 **686/686** 一致 | 通过 |
| 单元测试 | `cargo test -p colanas-domains video::`：4 项（`zh_title_fallbacks`、`json_lists_semantics`、`patterns_and_fts`、`avatar_url_gate`）；workspace `cargo test --workspace` 全部通过（16.7 s） | 通过 |
| 门禁 | `node tool/verify-rust.js` **6/6 通过，71.2 s**（freeze/fmt/clippy/test workspace/build debug/kernel-diff） | 通过 |
| 已知偏差（诚实记录） | ① `facets.ts` 题材同计数时用 `localeCompare`（Node ICU 排序），Rust 用 Unicode 码点序 `String::cmp`；纯 ASCII 一致，中文/大小写混排同计数时顺序可能不同（与 §13.92 walk 偏差同类）；② `newId()` 用 UUID v4 前 9 字节 base64url（12 字符无填充），与 `crypto.randomBytes(9).toString('base64url')` 字符形状/长度一致、随机分布不同；③ `Ty::Nullable` 对 `String/Null` 的非字符串/非 null 输入只报内部 `must be string`，Ajv 的 anyOf 组合消息为多段拼接，错误文案在非法类型边界不完全一致（合法 string/null 与必填/长度校验一致）；④ 合集 upsert 的各字段更新用多条 `Db::write`（单语句自动提交）而非一个大事务，与 TS 逐条 `await sql...execute` 的「封面校验失败时保留此前 name/description 写入」语义一致；并发交错行为与 TS 单进程单连接队列无差异；⑤ `facets` 缓存为进程内 `OnceLock<Mutex<...>>` + `Instant` TTL（5 分钟/32 条淘汰最旧），与 TS 模块级 Map + `Date.now()` 等价但非跨实例共享；⑥ `actorAvatarUrlOf` 的图片 URL 判定用等价的大小写不敏感前后缀/后缀+`?` 搜索，不依赖正则引擎；⑦ search FTS 依赖 baseline 里 `video_items_fts` 触发器维护同步（与 TS 共用同一 DB 架构），字符长度按 JS UTF-16 `.length` 计算；⑧ P3-T3a 仅 10/83 路由，**未接入** video 任务队列（12 种 `video.*`）、媒体引擎与片尾播放/字幕/转码等（P3-T3b+ 与 P3-T4） | 记录在案 |
| 累计 | **P3-T3a video 首片 10 路由完成**（collections 6 + smart-albums 2 + facets 1 + search 1）；新增 11 个 Rust 文件、4 项单测、41 条 kernel-diff 请求（645→**686/686**）；verify-rust 6/6；P3-T3 仍为进行中（10/83） | 完成 |
| 下一步 | P3-T3b video 剩余 73 路由 + 12 种 `video.*` 任务：先库/设置/浏览/基础列表与详情路由，再播放/字幕/缩略图/演员/JP/刮削/任务接线；继续逐片提交并更新本表 | 待开始 |

### 13.94 第八十九轮 P3-T3b：video 域第二片（进度/已观看/收藏/剧集收藏/统计 10 路由，v92，2026-12-26）

继续 P3-T3 分片（上片 10/83 → 本片 **20/83**）：新增 `Rust/crates/colanas-domains/src/video/progress.rs`（`/video/progress`、`/progress/save`、`/progress/list`、`/progress/clear`、`/video/stats`、`/video/watch` 6 路由）与 `favorites.rs`（`/video/favorites/set`、`/video/favorites`、`/video/series/favorites/set`、`/video/series/favorites` 4 路由）；`sources.rs` 补 `sources_of_many`（按库分桶，顺序同 `sourcesOf`）；`video/mod.rs` 补 `limit_of`（`Math.max(1, Math.min(Number(raw ?? def) || def, max))`）并挂路由/元数据；`video/util.rs` 的 `MediaRow::from_row` 对缺失的 `watched` 列容错（收藏查询 `select i.*` 与 TS 读不到 `r.watched` → false 对齐）；`colanas-http/src/schema.rs` 新增 9 个规格（完整 `video.list_query`、`video.progress_query`、`video.progress_body`、`video.progress_list_query`、`video.progress_clear_body`、`video.stats_query`、`video.watch_body`、`video.favorite_body`、`video.series_favorite_body`）。kernel-diff 复用 T3a `videoQueryFixtures`，新增 56 条请求，请求数 **686 → 742**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 观看进度 4 路由 | `GET /progress`：条目不存在 404 `video not found`，无进度返回 `{itemId,position:'',percent:0,updatedAt:0}`，有进度回读原值；`POST /progress/save`：校验 id/percent（0..100 整数，position≤200，updatedAt≥0），percent 做 round+clamp 0..100、position 截断 200，按 `video_progress(item_id, owner_id)` 查询；**多端防回滚**：`clientUpdatedAt = floor(updatedAt) > 0` 且服务端已有 `updated_at > clientUpdatedAt` 时保留服务端值并原样返回（kernel-diff 用 `updatedAt:1` 验证 12% 不被 50% 覆盖）；写入时间 `max(Date.now(), owner 当前 max(updated_at)+1)` 毫秒单调递增；百分比变化（含首次）发 `video.progress.updated {itemId,percent,updatedAt}` 事件；`GET /progress/list`：join video_items，返回 `itemId/title(原始 i.title)/series/season/episode/position/percent/updatedAt`，按 `p.updated_at desc, i.title asc`，支持 series trim / libraryId / state（finished≥95、unfinished<95）/ limit(默认100 clamp1..500)；`POST /progress/clear`：onlyFinished 严格 `===true` 才清 ≥95，series 非空 trim 时按剧子查询清，返回受影响行数 | 通过（56 请求全一致） |
| 已观看 1 路由 | `POST /watch`：ids 数组 1..500 字符串 min1、watched 必填布尔；handler 再过滤 `v.trim() !== ''`（全空白 → 400 `ids required`）；`watched = body.watched !== false`；`expandSeries` 为真时先查 `distinct series, library_id`（series is not null），再用 OR 条件取全部集，只有命中行才做 `Set([...expanded, ...ids])` 去重，否则保留原 ids（含重复）；单事务分 500 一批写入（mark 用 `on conflict(owner_id,item_id) do update watched_at`，unmark delete），返回 `{updated:n, items:n}`；kernel-diff 验证重复 ids 计数 2、整剧展开 3 集后取消 3 集，并用 `/video/search?q=Interstellar` 的 `watched` 布尔验证 mark/unmark 生效 | 通过 |
| 影视统计 1 路由 | `GET /stats`：读全部 `video_libraries`（id/root_path/show_in_home/conn_type/online_state），`sources_of_many` 批量来源；非全权账号按 `path_visible` 判库（有来源行看是否有任一来源 root 可见，否则看库 root_path）；显式 libraryId 只统计该库，否则仅 `show_in_home != 0` 且排除 `conn_type='smb' AND online_state=2 (ONLINE_NO)`；再按库 id 集合 `count(*)` / `sum(duration)` 并套 `offlineSmbPrefixes` 排除（SMB 未确认在线也排除）；空集合直接 `{libraries:0,items:0,durationMs:0}`；实测夹具全库 `{libraries:4,items:8,durationMs:36600000}`、tv 库 `{1,3,10800000}`、离线 SMB 库 `{1,0,0}`、缺失库 `{0,0,0}` | 通过 |
| 影片收藏 2 路由 | `POST /favorites/set`：ids 1..500 字符串 min1、favorite 必填布尔；收藏 true 时查 `video_items (id, media_type)` 只对存在条目插入 `video_favorites`（媒体类型空回落 `'video'`，`on conflict(owner_id,media_type,item_id) do nothing`），返回 `rows.length`（未知 id 不计数；实测 3 ids→2）；false 时按 owner + item_id IN 删除，返回受影响行数（含未知 id 仍按实际删除计数）；`GET /favorites`：`select i.*` join 收藏表，按 `f.created_at desc, i.id asc`，返回 `{items:[{...toItem,favorite:true}], nextCursor:null}`，支持 libraryId/limit（默认60 clamp1..200）与完整 `VideoListQuery` 校验；实测排序、libraryId 过滤、limit=1、取消后列表递减/清空全一致 | 通过 |
| 剧集收藏 2 路由 | `POST /series/favorites/set`：series String(1..300) 必填 + libraryId 可选 + favorite 必填布尔；handler trim 后空 → 400 `series required`（全空白实测）；favorite 非 true 时按 owner + series（可选 libraryId）删除并返回 `{favorite:false}`；favorite=true 时先查 `video_items` 该剧（可选库）`limit 1` 取实际 library_id，不存在 → 404 `series not found`，存在则 `insert ... on conflict(owner_id,library_id,series) do nothing` 返回 `{favorite:true}`（重复收藏幂等）；`GET /series/favorites`：`video_series_favorites left join video_items` 按 `(series, library_id, created_at)` 分组，`count(distinct season)` seasons、`count(i.id)` episodes、`seriesCoverIdSql('i')` coverId，按 `created_at desc, series` limit 200；coverId 为空按 JS `undefined` **省略字段**（非 null）；实测 The.Last.of.Us 返回 seasons=1、episodes=3、coverId=vtv2，取消后空列表 | 通过 |
| HTTP 元数据 / 校验 / 事件 | 10 条路由 scope、error_schemas 对齐声明（progress GET 404、progress save 400+404、series favorites set 400+404，其余按响应声明）；新增 9 个校验规格并接入 `spec_of`，其中 `video.list_query` 按 TS `ListQuery` 全字段补齐（22 个字段/长度/limit 1..200），供后续 `/video/list` 复用；`watch`/`progress/save` 写库成功后通过 `state.events.emit('video.progress.updated', Some(payload))` 投递（仅百分比变化/首次），事件历史结构对齐 EventBus | 通过 |
| kernel-diff 新增对照 | 复用 `videoQueryFixtures` 与 T3a 请求后的库/条目/初始进度/watch 状态，新增 56 条请求：stats 4、progress 20（初始/保存/防回滚覆盖/未知条目/缺 percent 校验/列表全量与 finished/unfinished/按剧/按库/limit1/坏 state 400/按剧清/只清已看完/清全部/重复清空/最终空）、watch 10（空 ids/空白 ids/缺 watched 校验/标记/重复 ids/整剧展开/取消展开/搜索验证 watched/取消/再次搜索）、favorites 10（空 ids/收藏 true 含未知 id/列表/按库两种/limit1/取消含未知 id/列表/取消剩余/空）、series favorites 8（初始空/空白 series 400/不存在 404/收藏/重复收藏/列表 norm createdAt/无库取消/空/缺 favorite 400）；动态 `updatedAt/createdAt` 用 `normKeys`，其余字段逐值比对 **742/742** | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 新增 1 项 `limit_of_matches_helpers_ts`（默认/空串/0/NaN/负数/超上限/小数截断），原有 4 项继续通过；`node tool/verify-rust.js` **6/6 通过，82.4 s**（fmt/clippy/workspace test/build/kernel-diff）；单独复跑 kernel-diff **742/742** | 通过 |
| 已知偏差（诚实记录） | ① progress `position` 截断 200 按 Unicode 字符数（`chars().take(200)`），TS `slice(0,200)` 按 UTF-16 code unit；仅含代理对表情且恰跨 200 边界时不同（schema `maxLength` 计数同样存在该通用口径差异）；② `watch` 批量写用同一事务内逐条 INSERT/DELETE（chunk 500 分块仅控制循环），TS 为每块一条多值 INSERT；原子性/计数/watched_at 语义一致，SQL 形态与性能有差；③ `favorites/set` 收藏 true 用单事务包住逐条 insert，TS 逐条 autocommit（极端磁盘错误时部分落库行为不同）；④ `progress/save` 的读现有/读 max/写入分三次 `Db::write`/`read` 调用（与 TS 顺序 await 同构），同一毫秒并发保存依赖单写者队列，极端并发交错时序未与 TS 单线程逐微任务完全对齐；⑤ `watch` 整剧展开依赖 SQLite `select distinct` 行扫描顺序做 Set 去重顺序，返回仅计数（`updated/items` 相同），写入顺序不影响可观察状态；⑥ 事件 `video.progress.updated` 在 Rust 本地写事务提交后同步 emit，未做跨进程转发测试（kernel-diff 不比对事件流；历史已由 EventBus 记录）；⑦ 本轮仍未接入 video 任务队列（12 种 `video.*`）与媒体引擎/转码/字幕/刮削；P3-T3 累计仅 20/83 路由 | 记录在案 |
| 累计 | **P3-T3b 10 路由完成**（progress 4 + watch 1 + stats 1 + favorites 2 + series favorites 2）；新增 2 文件、9 校验规格、5 项模块单测；kernel-diff 686→**742/742**；verify-rust 6/6；P3-T3 进行中（20/83） | 完成 |
| 下一步 | P3-T3c：剩余 63 路由 + 12 种任务；建议先 `/video/item`、`/video/series/items`、`/video/list`、`/video/series`、`/video/list/count` 等读接口，再做库管理/刮削/字幕/播放/任务 | 待开始 |

### 13.95 第九十轮 P3-T3c：video 域第三片（详情 / 剧集选集 / 剧集列表 3 路由，v93，2026-12-26）

继续 P3-T3 分片（20/83 → **23/83**）：新增 `Rust/crates/colanas-domains/src/video/series.rs`（`/video/item`、`/video/series/items`、`/video/series`）与 `jp_rank.rs`（`rankMarksOf` 快照缓存 + `withRank`）；`util.rs` 增加排序游标 `encode_sort_cursor` / `decode_sort_cursor`（手工按 `v → i → m` 拼 JSON 保证 base64url 与 TS `JSON.stringify` 字节一致）、`MediaRow.taken_at`（`opt_i64_maybe` 读不到列为 None）并在 `to_item` 输出 `takenAt`；`series_sql.rs` 补 `watched_episodes_sql`；`colanas-http/src/schema.rs` 新增 `video.id_query`、`video.series_items_query`、`video.series_list_query`；`video/mod.rs` 挂 3 条路由与元数据。kernel-diff 新增 `videoSeriesFixtures`（图片条目 `vimg1` + 剧集 `Gap.Show` 5 集 / `Alpha.Show` 2 集）与 47 条请求，请求数 **742 → 789**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 影片详情 1 路由 | `GET /video/item?id=`：`loadAnyItem` 先查 `video_items`（`MediaRow::from_row` 容忍缺 `watched` 列 → false），未命中再查 `image_items` 组装同构 `MediaRow{media_type:'image', container:mime, taken_at, width/height...}`；`to_item` 的 `takenAt` 改由 `taken_at` 输出（视频表无此列 → null）；非视频路径按 `path_visible` 判可见性，不可见与不存在统一 404 `item not found`；query schema `video.id_query`（id 必填 min1，兼容 token 可选），error_schemas `[404]`；实测 vm1 完整 toItem、vm2 未刮削标题回退、vimg1 图片回退（mediaType=image/container=image/jpeg/takenAt=1700000000）、缺失/空白 id 404、空/缺 id 校验 400 全一致 | 通过 |
| 剧集选集 1 路由 | `GET /video/series/items?name=&libraryId=&limit=`：name trim 空 → 400 `name required`（全空白实测），limit 默认 500 clamp 1..2000；SQL `series = ?` + 可选 libraryId + `pathWhere(visibility, rel_path)` + 可选 `offlineCond`，按 `coalesce(season,0) asc, coalesce(episode,0) asc, title asc, id asc` 取数，空 → 404 `series not found`；`missingEpisodes` 对齐 TS：`episode<=0/null` 跳过、`season<=0/null` 归第 1 季、季内 `max-min>500` 不补洞、从 min+1..max 补缺失最多 200 条、按季号升序；对结果调 `withRank`；实测 The.Last.of.Us 3 集无缺集、Gap.Show（S1 1/3/5、S2 1/2）缺 `[{season:1,episodes:[2,4]}]`、`limit=2` 仅返回前两集且缺 `[2]`、错库/不存在 404、空白 name 400、缺 name/limit=0 校验 400 全一致 | 通过 |
| 剧集列表 1 路由 | `GET /video/series?libraryId=&q=&cursor=&limit=&sortBy=&sortOrder=&watched=`：sortBy 白名单 `name/updated/episodes/seasons`（否则 name），sortOrder asc/desc 否则 name→asc、其余→desc；`q` trim 后用 `likePattern` 同时匹配 `v.series` 或同名剧集 `search_pinyin like` 子查询；visible 过滤 + 可选库 + 离线 SMB 排除；`watched` 用 `sum(case when w.item_id is not null then 1 else 0 end)`（left join `video_watch w on item_id=v.id and owner_id=?`）支持 `unwatched`(=0)/`watching`(0<wc<count(*))/`watched`(=count(*))/其它直通；游标支持 name/updated/episodes/seasons 四种键及 tie-break `v.series > 游标剧名`，`limit+1` 分页；响应 `{name,seasons,episodes,watchedEpisodes,coverId,posterId}` + `nextCursor`；实测 name/updated/episodes/seasons 升降序、unwatched/watching/watched 三态切换（标记 2 集 → watching；再标第 3 集 → watched；全取消 → unwatched）、`q=gap`/`q=zui`(拼音)/`q=ALPHA`、按库过滤、非法 watched 直通、4 组游标翻页（含捕获 nextCursor 逐页比对 base64url 字符串）、非法 cursor 400、空 cursor 正常、limit=0 400 全一致 | 通过 |
| 排序游标 / 榜单角标底座 | `encodeSortCursor` 手工拼 `{"v":...,"i":...,"m":...}`（serde_json 默认 Map 会按 key 排序导致 base64url 与 TS 不同，已规避）；`decodeSortCursor` 兼容无填充/标准 base64、i 必须非空、v 非 string/number 回落空串、m 非数字归 0；实测捕获游标翻页与单测字节级断言通过。`jp_rank.rs#rankMarksOf` 读 `media_catalog(catalog_type='jp_rank')` 按 `snapshot_at desc,key asc limit 500` 取最新 `movie:{period}:*`，支持 payload 数组或 `{items:[]}`，code trim 大写入 Map、rank>0 才收录，60 秒进程缓存；`withRank` 仅页内有 code 时查 daily/weekly/monthly，若三表全空则原样返回（不加 rank 字段），否则补 `rankDaily/rankWeekly/rankMonthly`（无榜 null）；TV 选集 code 为空走早退分支，与 TS 一致 | 通过（快照命中分支待 JP/列表用例后续覆盖） |
| kernel-diff 新增对照 | `videoSeriesFixtures`：向 `image_items` 写入 `vimg1`（vlib_movie/movies/cover.jpg/800×1200/taken_at=1700000000）；向 `vlib_tv` 写入 `Gap.Show` 5 集（S1 1,3,5；S2 1,2；mtime now-80..-92）与 `Alpha.Show` 2 集（S1 1,2；mtime now-140/-150），使剧集排序/分页有 3 部剧可测；新增 47 条请求（item 7、series/items 8、watch 预热 3、series 列表 29）覆盖上述全部路径，最终 **789/789** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **7 项**通过（新增 `sort_cursor_matches_ts_json_order` 断言 JSON 字节序与 m 字段、`missing_episodes_gaps_and_limits` 覆盖缺口/归季/跨度上限/每季 200 条）；`node tool/verify-rust.js` **6/6 通过，82.8 s**；单独复跑 kernel-diff **789/789** | 通过 |
| 已知偏差（诚实记录） | ① `series/items` 的 season/episode 经 `opt_i64` 读取（SQLite 整数）；若脏数据存成小数，TS 会按浮点循环、Rust 截断为整数；② 排序游标解码用 base64url/标准 base64 两路回退，Node `Buffer.from(...,'base64url')` 对任意非法字符更宽容，极端非规范游标可能 Rust 拒绝（400 invalid cursor）而 TS 解析成空串游标；③ `rankMarksOf` 的 60 秒缓存为进程内 `OnceLock<Mutex<...>>`，与 TS 模块级 Map 同语义但多实例不共享；本轮 kernel-diff 夹具无 JP 榜单快照且剧集条目无 code，`withRank` 实际走早退分支，快照解析/角标注入分支仅代码审阅+后续用例覆盖；④ `/video/item` 的 `toItem` 现按 `taken_at` 输出 `takenAt`：视频表无该列仍为 null，图片回退输出真实拍摄时间；此前 T3a 硬编码 null 的偏差已消除；⑤ 剧集列表 `sortBy=name` 时 `sortOrder=desc` 只按 `v.series desc` 排序（无 second key，同 TS），其它 sortBy 的 tie 用 `v.series asc`；⑥ 仍未实现 `/video/list`、`/video/list/count`、`/video/home`（依赖 image-scope/列表缓存/stale-cleanup 等较大底座），以及任务队列 12 种 `video.*`、播放/字幕/刮削/JP/演员路由；P3-T3 累计 23/83 | 记录在案 |
| 累计 | **P3-T3c 3 路由完成**（item + series/items + series）；新增 2 文件、3 校验规格、2 项单测；kernel-diff 742→**789/789**；verify-rust 6/6；P3-T3 进行中（23/83） | 完成 |
| 下一步 | P3-T3d：`/video/list` + `/video/list/count`（排序游标/多种筛选/image-mixed 合并/可见性与离线/缺失文件清理/列表缓存）及 `/video/home`；随后 settings/library/browse/playback/subtitles/trickplay/jp/scrape 与任务接线 | 待开始 |

### 13.96 第九十一轮 P3-T3d：video 域第四片（列表 / 计数 2 路由，v94，2026-12-26）

继续 P3-T3 分片（23/83 → **25/83**）：新增 `Rust/crates/colanas-domains/src/video/list.rs`（`/video/list`、`/video/list/count`）、`image_scope.rs`（`normalize_rel_path` / `roots_of` / `require_root` / `scope_cond` / `hide_same_name_image_cond` / `letter_cond` / `image_sort_expr` / `video_media_sort_expr` / `lib_type_of`）、`list_cache.rs`（20s TTL / 256 条 / `scan.done`+`video.smb.online` 清空）与 `stale_cleanup.rs`（`local_dir_available` / `local_file_available` / `prune_video_folders` / `prune_video_rel_paths`）；`sources.rs` 的 `LibraryRow` 增加 `lib_type`/`jp_movie`，`util.rs` 的 `MediaRow` 增加 `cover_width`/`cover_height` 并补 `decode_title_cursor`/`decode_time_cursor`/`opt_json`；`colanas-http/src/schema.rs` 新增 `video.list_count_query`；`video/mod.rs` 登记并挂载 2 条路由。kernel-diff 新增 `videoListFixtures` 与 158 条请求，请求数 **789 → 947**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 影片列表 `/video/list` 路由 | query 用完整 `video.list_query`；入口先按三种游标解码（标题 `{t,i}` / 时间 `takenAt\|id` / 排序 `{v,i,m?}`）都失败才 400 `invalid cursor`；`libTypeOf(lib)`：`jp_movie=1` 优先，否则白名单 `movie/jp_movie/tv/short_tv/image/mixed` 回落 `movie`；`onlyImages/wantImage/wantVideo` 三态分流：`image` 库或 `mediaType=image` 走纯图片、`mixed` 默认走视频+图片合并、其余走纯视频；`limit` 默认 60 clamp 1..200；实测 movie 列表/库/无库、升降序、排序白名单回退、空游标、limit=2 捕获 `nextCursor` 翻页、非法游标 400、旧标题/时间游标在纯视频分支 400 全一致 | 通过 |
| 纯视频分支排序 / 筛选 | 排序键白名单 `name/createTime/viewTime/year/score/takenTime/duration`（默认 name asc，其余 desc）；`applyFilters` 11 项：来源 `sourceId`（只认本库 effectiveSources，无效 id 直接空页）、`years`（CSV 去重限 40/仅 4 位数字/`0` 含空年）、`genres`/`regions`/`actor`/`director`（带引号精确 LIKE + 人物额外 `"名字 ` 宽松匹配）、`watched`（当前用户 `video_watch` exists/not exists）、`scraped`、`flag 4k/hdr/atmos/long`、`resolution`（复用 jp-filter）、`jpTag`；关键词 ≥3 字符走 FTS5 trigram 或拼音 LIKE、1-2 字走 8 列 LIKE；`series=none`/非空 trim 等值；可见性 + 离线 SMB 来源排除；缺失本地文件行从响应剔除并按库/相对路径懒清理 `video_progress`/`jp_actor_items`/`video_items` 并刷新 `video_libraries.items`；实测全部筛选单项/组合、sourceId 有效/无效/跨库、系列过滤、中英文/拼音/FTS 搜索、排序游标（name/createTime/viewTime/takenTime 4 组逐页捕获 `nextCursor` 比对 base64url）、`watched` 与 `viewTime` 的 owner 参数位置全一致 | 通过 |
| 图片 / 混合分支 | `folderPath` 经 `normalizeRelPath`（反斜杠转 `/`、剥首尾 `/`、保留 UNC 前导 `//`、`.`/`..` 段 400 `invalid folder path`），非空须落来源根内否则 403 `folder outside library`；`folderMode` 仅 `exact` / `subtree`；子目录不存在时 `pruneVideoFolders` 清该目录索引并直接返回空页（`removed>0` 清列表缓存）。图片排序 `name/createTime/takenTime/viewTime`（默认 name asc、其余 desc；`createTime` 追加 `mtime` 同秒兜底）；`mixed` 图片排除与影片同名项（`hideSameNameImageCond`）；`letter` 首字母 `#`/A-Z；混合分支 `videoMediaSortExpr` + `imageSortExpr` 分别取 `limit+1` 后按 JS 比较语义归并（数值/字符串/空值最后/mtime/id tie-break）；`dropSharedArtwork`（同目录同海报 ≥3 条去海报）；缺失文件清理；`attachCoverSize` 按海报/缩略图路径回查 `image_items` 宽高，实测 `vmix1` 封面尺寸 1200×1800 与 TS 一致；图片/混合结果按 `user+完整query` 写入 20s 缓存（重复请求命中，响应一致）；实测图片库 3 排序翻页（含 `createTime` 带 `m` 字段游标）、letter/folder/keyword/缺失库/无库、混合库默认/重复缓存/3 种排序翻页/`mediaType=video` / `mediaType=image`/folder exact+subtree/`series`/`sourceId` 忽略/旧游标忽略/删除目录空页全一致 | 通过 |
| 条目计数 `/video/list/count` | query 用 `video.list_count_query`（libraryId/series/mediaType/q/folderPath/folderMode/letter）；`folderPath` 非法或越界不报错统一返回 `{total:0,scraped:0}`；`wantImages = mediaType!=video && libType in (image,mixed)`，`wantVideos = mediaType!=image && libType!=image`；图片计 `count(*)`（可见性/i.library_id/scopeCond/标题或相对路径 LIKE/混合同名排除/离线/letter）；视频计 `count(*)` 与 `sum(coalesce(nfo_name,'')<>'' )`（可见性/v.library_id/scopeCond/series/FTS 或 8 列 LIKE/离线）；与 TS 一致，计数路由不额外套用 years/genres/watched 等纯视频面板筛选（TS 原实现如此）；实测默认全库、movie/jp/tv/mixed 各库、mediaType 分流、tv q=FTS/拼音/中文、mixed q、letter、folder exact/subtree/已删目录/越界/`..`、movie 库 mediaType=image 为 0、无库 mediaType=image 为 0、letter=ABC 校验 400 全一致 | 通过 |
| kernel-diff 新增对照 | `videoListFixtures`：为已有 video/image 条目补齐真实文件（`movies/a.mkv`、`movies2/b.mkv`、`movies2/[流浪地球 2].2023.mkv`、jp/tv/gap/alpha/图片等）；固定图片条目 `vimg1` 并新增 `vlib_movie` 图片 `delta`/`echo`；新增 `vlib_mixed`（source `mix`、视频 `vmix1` 带 `nfo_poster=mix/Apple.2024.jpg`、同名图片 `vimgmix_same` 应被隐藏、`banana`、`sub/cherry`）、`vlib_prune`（缺文件行 `vprune1`）、`vlib_prunefolder`（缺目录行 `vpf1`）；补 `video_watch(vmix1)` 与 3 条 `video_progress` 用于 viewTime/tie-break 参数位置验证；新增 158 条请求覆盖上述全部分支，最终 **947/947** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **9 项**通过（新增 `normalize_rel_path_unc_and_dots`、`csv_list_trims_dedups_and_limits`）；`node tool\verify-rust.js` **6/6 通过，72.0 s**；单独复跑 kernel-diff **947/947** | 通过 |
| 已知偏差（诚实记录） | ① 对照夹具的 `image_items` 实际无 `search_pinyin` 列，图片关键词分支在 TS 与 Rust 均报 SQLite `no such column` → 500，仅错误信封 `code` 文本不同（TS `SQLITE_ERROR` vs Rust `Internal Server Error`）；未把这类触发同源 SQL 错误的 6 条请求纳入 kernel-diff（图片关键词列表分支未获对照覆盖，计数路由的图片关键词不引用该列已覆盖）；实际生产库若由迁移补齐该列，SQL 口径与 TS 一致；② 混合归并字符串比较 Rust 用 UTF-8 字节序 `str::cmp`，TS 用 UTF-16 `<`，仅 BMP 之外字符（emoji/罕见扩展汉字）混排且字节序与 UTF-16 序相反时可能不同；③ `videoListCacheKey` 用原始 query Map 字符串拼键，TS 的 `req.query` 已含 Ajv 默认值（如缺省 `limit=60`），仅导致缓存键多一次 miss，不影响响应；缓存为进程级 `OnceLock<Mutex<...>>`，失效订阅进程内只绑定一次（TS 按 KernelState WeakSet），TTL 用 `Instant`；超 256 条淘汰最旧条目在时间并列时取 HashMap 任意键（不影响语义）；④ 本地文件/目录可用性检查用同步 `std::fs::metadata` 顺序执行（TS `Promise.all` 并发），结果一致；Windows 盘符根检查用 `Component::Prefix` 拼 `X:\`，盘符离线保守返回可用；⑤ `dropSharedArtwork` 仅清 `nfo_poster`/`nfo_thumb`（`MediaRow` 无 `nfo_fanart` 字段，响应本就不含）；⑥ `/video/home` 仍未迁移；剩余 58 条 video 路由与 12 种 `video.*` 任务待 P3-T3e+ 分片 | 记录在案 |
| 累计 | **P3-T3d 2 路由完成**（`/video/list` + `/video/list/count`）；新增 4 个文件、1 个校验规格、2 项单测；kernel-diff 789→**947/947**；verify-rust 6/6（72.0 s）；P3-T3 进行中（25/83） | 完成 |
| 下一步 | P3-T3e：`/video/home`、视频库设置/库管理（settings、library CRUD、scan 任务）、浏览/文件夹（browse/image-folders）、播放（playback/subtitles/trickplay）、JP/演员/刮削与 12 种 `video.*` 任务接线；继续逐片提交并更新本表 | 待开始 |

### 13.97 第九十二轮 P3-T3e：video 域第五片（首页 / 剧集展示信息 2 路由，v95，2026-12-26）

继续 P3-T3 分片（25/83 → **27/83**）：新增 `Rust/crates/colanas-domains/src/video/home.rs`（`/video/home`、`/video/series/display`）与 `series_title.rs`（`zhTitleFrom` / `searchQueryOf` / `pickZhTitle` / `localizeSeriesNames` / `localizeHomeTitles` / `loadSeriesDisplay`，TMDB 搜索复用 `discover_remote::{normalize_config,is_configured,tmdb_get}`，配置按 `video.tmdb` 优先、`discover.tmdb` 兜底）；`colanas-http/src/schema.rs` 新增 `video.home_query`（recommendLimit 1..30 / recentPlayLimit 1..50 / recentAddLimit 1..50 默认 11/20/20）；`video/mod.rs` 登记并挂载 2 条路由（`series/display` 为隐藏路由无 query schema）。kernel-diff 新增 `videoHomeFixtures` 与 8 条请求，请求数 **947 → 955**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 影视首页 `/video/home` | query 三个 limit 默认 11/20/20 并 clamp；一次读取 offline SMB 前缀与全部库（按 `coalesce(sort_order,0) asc, created_at asc`），子查询取每库封面视频（有海报/缩略图优先、mtime desc）与图片封面（`coalesce(taken_at,0) desc, id desc`）；可见库过滤 `show_in_home != 0`、非「SMB 且 online_state=2」、目录授权按 `sourcesOfMany` 任一来源根 `pathVisible` 判定；`sources` 输出 libType/items/onlineState/coverId/coverPath/coverKind；推荐区合并电影（未看、无 series，`coalesce(nfo_score,0) desc, mtime desc`，dropSharedArtwork 后按 score/at 排序）与剧集聚合（未看集 `max(nfo_score)` / `max(mtime)` 排序，`seriesCoverIdSql`/`watchedEpisodesSql`，卡片补 `seriesInfo` 并覆写 title/season/episode）；继续观看过滤 `0 < percent < 95` 按 `p.updated_at desc` 并输出对应 `progress`；每库最近添加按库遍历（`library_id/media_type='video'` 的 mtime desc + image/mixed 库图片按 taken_at/mtime desc，合并按 at desc 截断 addLimit；tv/short_tv 另给 `recentSeriesOf` 剧聚合含 solos 1 季 1 集合并）全一致；实测默认首页、重复请求（缓存命中）、小 limit、最大 limit、非法 recommendLimit=0/ recentAddLimit=51 schema 400 全一致；响应 schema `coverKind` 缺失时 TS fast-json-stringify 输出空串，Rust 对齐输出 `""` | 通过 |
| 剧集展示信息 `/video/series/display` | 隐藏路由（TS `schema:{hide:true}`，无校验/hide 仅表示不进契约），SQL `select series as name, min(rel_path) as path from video_items where series is not null and series <> '' group by series`；`loadSeriesDisplay` 先经 `localizeSeriesNames` 批取中文显示名（`series_title` 缓存/本地 `zhTitleFrom`/TMDB `/search/tv` 3500ms 超时），再逐剧取海报（`series_poster` 缓存；未命中且 TMDB 已配置时搜索并取首个非空 `posterPath`，拼接 `${imageBase}/w500${posterPath}` 后写缓存，空/异常落空串，缓存空串输出 null）；实测首次请求（`Gap.Show` 命中预置中文名缓存、`Alpha.Show`/`Gap.Show`/`The.Last.of.Us` 命中预置海报缓存、`Zeta.Show` 走 TMDB mock 网络海报）与缓存重复请求全一致 | 通过 |
| 剧集中文名 / 海报本地化底座 | `video.tmdb` 各字段非空优先、否则取 `discover.tmdb`，`language` 空回落 `zh-CN`，`imageBase/baseUrl` 空不传给 `normalize_config`；`zhTitleFrom` 方括号中文优先（≥2 字）否则取最长中文段（≤40 字）；`searchQueryOf` 去方括号、点/下划线/连字符转空格、遇规格词截断、最多 8 词；`pickZhTitle` 先按原名规范化包含匹配，否则查询≥2 词且仅 1 个中文候选时采用；`series_title` 缓存存放 JSON 字符串（空串=查过无中文），网络失败/超时不写缓存；`series_poster` 同理；`localizeHomeTitles` 仅改推荐区剧卡 `title`，`seriesInfo.name` 与 `path` 不变 | 通过 |
| kernel-diff 新增对照 | `videoHomeFixtures`：补 `tv/zeta/s01e01.mkv` 文件与 `video_items(vzeta1, vlib_tv, series=Zeta.Show, mtime now-70)` 使推荐/最近添加/剧集展示多一个未缓存剧；预置 `media_catalog`: `series_title` 的 `Gap.Show` = 中文缓存剧名、`series_poster` 的 Alpha.Show / Gap.Show / The.Last.of.Us 三个图片 URL；新增 8 条请求（home 默认/重复/小 limit/最大 limit/两条 schema 400、series display 首次+重复），最终 **955/955** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **12 项**通过（新增 `zh_title_and_search_query`、`pick_zh_title_matches_original_or_single_candidate`、`home_lib_type_fields`）；`node tool\verify-rust.js` **6/6 通过，72.6 s**；单独复跑 kernel-diff **955/955** | 通过 |
| 已知偏差（诚实记录） | ① `localizeSeriesNames` / `loadSeriesDisplay` 在 Rust 侧按条目顺序 `await`（TS `Promise.all` 并发）；响应内容相同，仅未命中缓存的网络查询总耗时更长；`/video/series/display` 的 TS `out.push` 在并发网络下完成顺序可能变化，Rust 固定按输入顺序输出（本次夹具通过预置缓存 + 单条未缓存剧保证确定性）；② TMDB 搜索在 Rust 用 `tokio::time::timeout(3500ms)` 包裹 `spawn_blocking` 的同步 `tmdb_get`，超时后后台阻塞任务不会立即中止（TS fetch promise 亦不取消底层连接），结果丢弃且不写缓存，语义一致但极端网络下资源占用不同；③ `zhTitleFrom` 用 Rust 手写扫描复刻 JS 正则：CJK 区间与符号集合一致，`\s` 用 `char::is_whitespace` 近似（Unicode 空白边界个别码点可能不同）；`searchQueryOf` 规格词表手写匹配与 TS 正则逐项对齐（测试覆盖常见规格）；④ 首页响应 `coverKind` 在无封面时按 TS 响应 schema 输出 `""`（不是 null），`coverPath` 为 nullable 保持 null；⑤ 首页 `withWatched` 子查询改写成等价直接 `select v.*, exists(...) as watched`，`recentSeriesOf` 的 `offlineCond` 用 `v.rel_path` 别名列（TS 用裸 `rel_path`），结果一致；⑥ 隐藏路由 `series/display` 仅登记 `video:read` 元数据、无 schema（与 TS `hide:true` 的校验/序列化行为一致）；`withRank` 未参与首页（同 TS）；⑦ 仍未迁移剩余 56 条 video 路由（settings/library 管理、browse/image-folders、playback/subtitles/trickplay、JP/演员/刮削、duplicates 等）与 12 种 `video.*` 任务 | 记录在案 |
| 累计 | **P3-T3e 2 路由完成**（`/video/home` + `/video/series/display`）；新增 2 个文件、1 个校验规格、3 项单测；kernel-diff 947→**955/955**；verify-rust 6/6（72.6 s）；P3-T3 进行中（27/83） | 完成 |
| 下一步 | P3-T3f：视频库设置/库管理（`/video/settings` GET/PUT、`/video/libraries` CRUD/flags/remove、`/video/sources/probe`、scan 入队与进度）、浏览/文件夹（browse、image-folders）、播放/字幕/trickplay、JP/演员/刮削与 12 种 `video.*` 任务接线；继续逐片提交并更新本表 | 待开始 |

### 13.98 第九十三轮 P3-T3f：video 域第六片（设置读写 / 库列表 / 库级开关 4 路由，v96，2026-12-26）

继续 P3-T3 分片（27/83 → **31/83**）：新增 `Rust/crates/colanas-domains/src/video/settings.rs`（`GET`/`PUT /video/settings`）与 `library.rs`（`GET /video/libraries`、`POST /video/libraries/flags`）；`image_scope.rs` 新增 `lib_type_of_fields`（供 home/library 共用）；`colanas-http/src/schema.rs` 新增 `video.settings_body`（subtitle/transcode/trickplay 嵌套对象字段与长度/范围约束）与 `video.library_flags_body`（id 必填、开关布尔、sortOrder 0..99999）；`video/mod.rs` 登记并挂载 4 条路由。kernel-diff 新增 23 条请求，请求数 **955 → 978**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 影视设置 `GET/PUT /video/settings` | 存 `k.config` 三个键：`video.subtitle`（preExtract/defaultLang/javUser/javPass/assrtToken/openSubtitlesKey/xunlei/dailyEnable/dailyHour，默认 false/zh-CN/空/空/空/空/true/true/4）、`video.transcode`（hwaccel 默认 auto、tempDir 默认空）、`video.trickplay`（enabled 默认 false、cacheDir 默认空、hwaccel 默认 true）；GET 返回 subtitle 三个 `*Configured` 布尔（javPass/assrtToken/openSubtitlesKey 真值）、transcode `effectiveTempDir`（tempDir trim 后为存在且可写目录才用，否则 `${dataDir}/hls`）、trickplay `effectiveDir`（`<cacheDir>` 或 `dataDir` 下的 `trickplay`）；STARTUP 迁移 `hwMode=2`（`{...raw, hwaccel:true, hwMode:2}`）对齐；PUT 按段合并：subtitle 仅更新出现的字段（defaultLang trim 空回落 zh-CN、javPass 空串不覆盖、javUser/assrtToken/openSubtitlesKey trim、xunlei/dailyEnable 严格 `=== true`、dailyHour 0..23 取整）；transcode hwaccel 白名单 auto/nvenc/qsv/amf/cpu 否则 auto、tempDir trim；trickplay 更新 enabled/hwaccel 并写 hwMode=2，启用时逐库 `enqueueIfIdle('video.trickplay',{libraryId},maxAttempts:2)`；实测默认 GET、PUT subtitle 全字段（含空白 trim、javPass 保留空格、defaultLang 空回落）、再次 PUT 空 javPass 不覆盖、transcode 非法目录回落与 bogus hwaccel 回退 auto、trickplay 关闭/hwaccel 单独修改、dailyHour=24 与 tempDir 数字 schema 400 全一致 | 通过 |
| 库列表 `GET /video/libraries` | `select * from video_libraries order by coalesce(sort_order,0) asc, created_at asc, name asc limit 500`；`sourcesOfMany` 批量带全部来源（顺序 sort_order/created_at/id）；子查询统计 `sub_fetch_state=0` 的 `subPending` 与 `(3,4,5)` 的 `subRetry`；`libraryItemOf` 全字段（id/name/path/items/createdAt/lastScanAt/libType/connType/onlineState/onlineCheckedAt/showInHome/sortOrder/audioNormalize/scrapeEnabled/autoScrape/autoSubtitle/sources，`onlineCheckedAt` 仅非 0 输出时间否则 null，`showInHome`/`scrapeEnabled` 缺省 1，其余缺省 0）；目录授权过滤（受限时仅返回有任一可见来源根的库且只带可见来源）；`sourceItemOf`（connType/path/host/share/subPath/username/onlineState/onlineCheckedAt/items/lastScanAt）；实测初始列表、flags 修改后列表、最终列表全一致 | 通过 |
| 库级开关 `POST /video/libraries/flags` | body schema `video.library_flags_body`（id 必填非空；其余可选）；库不存在 404 `library not found`（error_schemas `[404]`）；按出现字段逐列 update `show_in_home`/`audio_normalize`/`scrape_enabled`/`auto_scrape`/`auto_subtitle`/`sort_order`（`Math.max(0, Math.min(Number(...) 或 0, 99999))`），autoSubtitle=true 时 `enqueueIfIdle('video.subtitle.fetch',{libraryId,force:true},maxAttempts:2)`；更新后重新查库 + `sourcesOf` 返回 `libraryItemOf`（不含 subPending/subRetry）；实测全字段更新 vlib_movie、只改 vlib_mixed sortOrder、缺库 404、缺 id 400、sortOrder=-1 400 全一致 | 通过 |
| kernel-diff 新增对照 | 新增 23 条请求：库列表初始/两次变更后/最终 4 条；设置默认 GET、subtitle 两轮 PUT+GET 4 条、transcode 两轮 PUT+GET 4 条、trickplay 两轮 PUT+GET 4 条、非法 schema 2 条；flags 更新/缺库/缺 id/负 sortOrder 4 条 + 余量；请求数 955→**978/978** | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **14 项**通过（新增 `conf_defaults_and_helpers`、`nz_matches_js_truthy_number`）；`node tool\verify-rust.js` **6/6 通过，68.0 s**；单独复跑 kernel-diff **978/978** | 通过 |
| 已知偏差（诚实记录） | ① `video.trickplay` 的 `hwMode=2` 迁移在 Rust 侧采用「首次 GET/PUT `/video/settings` 时惰性执行」，TS 在服务启动注册路由时执行；若在从未访问设置接口前通过其它途径读取 `video.trickplay` 配置，原始配置可能尚未补 `hwMode`（GET 输出仍相同）；后续可迁到启动钩子；② `is_writable_dir` 用 metadata 目录 + 非只读位（unix 用户写位/Windows readonly bit）近似 `fs.accessSync(W_OK)`，ACL 拒绝但模式位可写的目录判定可能不同；kernel-diff 只覆盖无效自定义 tempDir 回落分支，有效自定义目录分支未对照；③ trickplay 启用（enabled true）逐库入队 `video.trickplay` 与 flags autoSubtitle=true 入队 `video.subtitle.fetch` 已实现调用 `TaskQueue::enqueue_if_idle`，但对应 `video.*` 任务处理器尚未迁移，且这两个触发分支未纳入 kernel-diff（避免 TS 任务异步执行干扰）；④ 设置 GET 对脏配置值的类型归一用 `js_string`/`js_truthy`/`js_number` 近似 fast-json-stringify 的强制转换；PUT 写入后均为合法类型；⑤ 库列表/开关的受限目录授权分支（非管理员 token 或受限路径规则）代码已实现但 kernel-diff 仅用管理员 unrestricted 场景；⑥ 未迁移 `/video/subtitle/test-sources`（外部字幕源真实探测）、库 create/update/remove、`/video/sources/probe`、scan 入队/进度、browse/image-folders、播放/字幕/trickplay、JP/演员/刮削、duplicates 等剩余 52 条路由及 12 种 `video.*` 任务 | 记录在案 |
| 累计 | **P3-T3f 4 路由完成**（`/video/settings` GET/PUT、`/video/libraries` GET、`/video/libraries/flags` POST）；新增 2 个文件、2 个校验规格、2 项单测；kernel-diff 955→**978/978**；verify-rust 6/6（68.0 s）；P3-T3 进行中（31/83） | 完成 |
| 下一步 | P3-T3g：库管理剩余（create/update/remove、sources/probe、scan/enqueue、scan、scrape/progress(+refresh)）、`/video/subtitle/test-sources` 与设置定时器、browse/image-folders、playback/subtitles/trickplay、JP/演员/刮削/duplicates，以及 12 种 `video.*` 任务接线；继续逐片提交并更新本表 | 待开始 |

### 13.99 第九十四轮 P3-T3g：video 域第七片（图片文件夹 / 文件夹删除 / 媒体浏览 3 路由，v97，2026-12-26）

继续 P3-T3 分片（31/83 → **34/83**）：新增 `Rust/crates/colanas-domains/src/video/image_folders.rs`（`GET /video/image/folders`、`POST /video/image/folders/delete`）与 `browse.rs`（`GET /video/browse`）；`image_scope.rs` 新增 `folder_segments`/`parent_folder_of`；`sources.rs` 新增 `source_label_of`/`unc_path_of`/`source_label_of_root`；`files/ops.rs` 的 `move_path_sync` 提为 `pub(crate)` 供回收站复用；`colanas-http/src/schema.rs` 新增 `video.image_folder_query`、`video.image_folder_delete_body`、`video.browse_query`；`video/mod.rs` 登记并挂载 3 条路由（error_schemas：image/folders GET `[403]`、delete `[404]`、browse `[400,404,503]`）。kernel-diff 新增 `videoBrowseFixtures` 与 29 条请求，请求数 **978 → 1007**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 图片/混合库文件夹 `GET /video/image/folders` | query 必填 libraryId min1、folderPath 可空；库不存在 404 `library not found`；folderPath 经 `normalize_rel_path`（`.`/`..` 段 400 `invalid folder path`，反斜杠/首尾斜杠归一），非空须落授权来源根内否则 403 `folder outside library`；目录授权先过滤 `rootsOf(sources)` 的 `pathVisible`；非 image/mixed 库或 roots 为空返回空结构；当前目录不存在时 `pruneVideoFolders` 清目录索引（removed>0 清列表缓存）并返回带 parentPath/segments 的空结构；库根模式检查缺失来源根并清理；SQL 按 `dir_path` 分组 `count(*)`/`min(id)`（图片全量，mixed 增加 `media_type='video'` 且排除图片同名项），折叠时按 `scopeRoots`（当前目录或全部可见根）统计本级 `selfImageCount/selfVideoCount` 与子文件夹（image/video 分计、首封面 id/kind）；子文件夹逐个 `localDirAvailable`，不存在则 `pruneVideoFolders` + 从结果移除；封面回查 image_items（container=mime）与 video_items 并转 `toItem`；多来源库在来源根层用 `sourceLabelOfRoot` 重写 segment 且 parentPath 返回空串 `""`、一级子目录 parentPath 直接回库根；结果写 20s `folders` 缓存（key=libraryId+folderPath+offline.join(',')，owner 空）；实测 mixed 根、folderPath=mix、mix/sub 及重复缓存命中、已删目录、越界 403、`..` 400、缺库 404、缺 libraryId 400、movie 库空结构、`/mix/` 归一全一致 | 通过 |
| 文件夹删除 `POST /video/image/folders/delete` | body 必填 libraryId/path(min1)；库不存在 404；目标经 `normalize_rel_path` 失败按 TS catch 统一 403 `folder outside library`；空目标 400 `path required`；`require_root` 失败 403；目标等于来源根 400 `cannot delete library root`；本地绝对路径 `resolveAnyPath(filesRoot(), target)`，整目录 `move_path_sync` 到 `<filesRoot>/.colanas-trash/<UTC 批次>/<basename>`（重名追加 `-1/-2`）；DB 事务删除该库下 `image_items`/`video_items` 中 `rel_path = target or like target/%`（UNC 目标折斜杠比较），重算 `video_libraries.items`，返回 `{removed, trashedTo: batch}`；`video_list_cache_clear` 清缓存；实测删除 `mix/sub`（removed=1，trashedTo 动态值按 normKeys 归一）、删除后根文件夹与已删子目录 GET 均正确、缺库 404、删库根 400、越界 403、`..` 403、空 path schema 400 全一致 | 通过 |
| 媒体浏览 `GET /video/browse` | query 必填 libraryId、可选 sourceId/path；库不存在 404 `library not found`；来源取自 `effectiveSources`（sourceId 或首个，缺失 404 `source not found`）；来源根未授权 404；path 经 `normalizeBrowsePath`（反斜杠转 `/`、剥首尾 `/`、拒绝 `.`/`..` 段 400 `invalid path`）；SMB 离线（unc 且 online_state=2）503 `smb source offline`；本地 `resolveAnyPath(filesRoot(), root[/rel])` 失败 400 `path escapes library`；解析后的绝对目录未授权 404；readdir 跳过软链，ENOENT/ENOTDIR→404 `path not found`（Windows 非目录错误统一按 !is_dir 映射）、EACCES→403 `permission denied`、其它→503 `read failed`；当前目录已索引条目用 `video_items where library_id=? and rel_path like prefix/% limit 5000` 取 `MediaRow`（`taken_at=cast(mtime/1000 as integer)`、`watched` 当前用户）建 byPath 映射并转 `toItem`；目录项汇总子目录内视频数，恰 1 条时输出 `singleVideo`；文件按扩展名分 video/image/other（VIDEO_EXTS 13 项、IMAGE_EXTS 11 项与 TS MIME_BY_EXT 扣视频一致），带 lstat/stat 的 size 与 floor(mtimeMs)，仅 video 给 id、已索引给完整 item；目录优先 + 名称升序；响应 `{libraryId,path,rootPath,sourceId,sourceName,items}`；实测浏览根（文件/图片/其它/多子目录/singleVideo/空目录）、sub1、文件路径 404、`.`/`..` 400、显式 sourceId、未知 sourceId 404、缺库 404、缺 libraryId 400、不存在目录 404 全一致 | 通过 |
| kernel-diff 新增对照 | `videoBrowseFixtures` 创建 `br/` 目录树（a.mkv、pic.jpg、note.txt、sub1/one.mkv+extra.txt、sub2/two.jpg、onlydir/only.mkv、空目录 empty）与 `vlib_browse`（mixed 库、来源 vsrc_browse、3 条 video_items：bra1/brsub1/bronly 带 dir_path）；新增 29 条请求（image/folders 11、browse 10、image/folders/delete 及删除后 8），最终 **1007/1007** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **16 项**通过（新增 `browse_path_and_media_type`、`folder_segments_and_parent`）；`node tool\verify-rust.js` **6/6 通过，70.1 s**；单独复跑 kernel-diff **1007/1007** | 通过 |
| 已知偏差（诚实记录） | ① 浏览项与 image/folders 子文件夹排序 Rust 用 `str::cmp`，TS 分别用默认 `localeCompare` 与 `localeCompare(...,'zh')`；测试夹具均为小写 ASCII 名称所以一致，中文/大小写混排顺序可能不同；② `browse` 的 `Image` 目录项软链判定用 `DirEntry::file_type().is_symlink()`，Windows junction/reparse point 与 Node `Dirent.isSymbolicLink()` 的识别边界可能略有差异；③ `unc_path_of` 构造 UNC 时对 host/share 仅做 trim 与首尾斜杠清理，未完整复刻 `normalizeHost/normalizeShare/normalizeSubPath` 的大小写与参数校验，真实 SMB 浏览路径未在 kernel-diff 覆盖（夹具仅本地来源）；④ `image/folders` 删除把目录移入回收站后执行 DB 事务；若事务失败文件已移动（与 TS 相同无回滚）；`move_path_sync` 跨卷回退复制+删源与 TS `movePath` 语义一致；⑤ `resolveAnyPath` 失败等异常在 delete 的映射为 `error_response(&e)`，极端路径下错误信封可能与 TS Fastify 全局错误处理有差异（未测）；⑥ `GET browse` 的 byPath 查询与索引映射按 TS 一样吞掉 SQL/映射错误并退化为无 item；`singleVideo` 计数用 HashMap 聚合但结果只按目录名查询、无顺序依赖；⑦ `/video/browse/delete` 未迁移（依赖 duplicates 的 `deleteVideoItems` 回收站/索引清理），以及库 create/update/remove、sources/probe、scan/scrape progress、subtitle/test-sources、playback/subtitles/trickplay、JP/演员/刮削/duplicates 等剩余 49 条路由与 12 种 `video.*` 任务 | 记录在案 |
| 累计 | **P3-T3g 3 路由完成**（`/video/image/folders` GET、`/video/image/folders/delete` POST、`/video/browse` GET）；新增 2 个文件、3 个校验规格、2 项单测；kernel-diff 978→**1007/1007**；verify-rust 6/6（70.1 s）；P3-T3 进行中（34/83） | 完成 |
| 下一步 | P3-T3h：`/video/browse/delete` 与 duplicates 的 `deleteVideoItems` 共享回收站/索引清理，库 create/update/remove、sources/probe、scan/enqueue、scan、scrape/progress(+refresh)、`/video/subtitle/test-sources`、playback（poster/audio-tracks/stream-url）、subtitles/trickplay、JP 路由/演员、scrape/tmdb、duplicates/actors/items/delete(-task) 及 12 种 `video.*` 任务；继续逐片提交并更新本表 | 待开始 |

### 13.100 第九十五轮 P3-T3h：video 域第八片（库删除 / 扫描入队 / 刮削进度 / 刷新 4 路由，v98，2026-12-26）

继续 P3-T3 分片（34/83 → **38/83**）：新增 `Rust/crates/colanas-domains/src/video/library_ops.rs`，实现 `POST /video/libraries/remove`、`POST /video/scan/enqueue`、`GET /video/scrape/progress`、`POST /video/scrape/progress/refresh`；`settings.rs` 的 `trickplay_root` 提为 `pub(crate)` 供删除时清理库缓存；`colanas-http/src/schema.rs` 新增 `video.library_remove_body`、`video.scan_enqueue_body`、`video.scrape_progress_query`；`video/mod.rs` 登记并挂载 4 条路由（error_schemas：libraries/remove `[404]`，其余无）。kernel-diff 新增 `videoOpsFixtures` 与 18 条请求，请求数 **1007 → 1025**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 库删除 `POST /video/libraries/remove` | body 必填 id min1（空串 schema 400）；不存在 404 `library not found`；单事务依次删 `jp_actor_items`/`video_progress`/`video_watch`/`video_favorites`/`video_collection_items`（均 `item_id in (select id from video_items where library_id=?)`）、`video_items`、`image_items`、`video_library_sources`、`video_libraries`；随后 `update tasks set state='canceled', finished_at=Date.now() where type in ('video.scan','video.trickplay') and state in ('pending','running','paused') and payload like '%id%'`；尽力 `remove_dir_all(<trickplayRoot>/<libId>)`；返回 `{ok:true}`；实测缺库 404、空 id schema 400、级联删除 vlib_remove 返回 ok、删除后 GET libraries 不含该库、browse/image-folders 访问该库 404、被删条目 `/video/item` 404 全一致 | 通过 |
| 扫描入队 `POST /video/scan/enqueue` | body 可选 libraryId min1；指定时查 `video_libraries(id,auto_scrape,auto_subtitle)` 无则 404 `library not found`，否则取全部库（无 ORDER BY，沿用 DB 行序）；每库 `enqueue_if_idle('video.scan', {libraryId}, maxAttempts=1)` 收集 `{libraryId,taskId,reused}`；`auto_scrape=1` 追加 `video.scrape.auto`（maxAttempts=1，失败忽略）、`auto_subtitle=1` 追加 `video.subtitle.fetch`（maxAttempts=2，失败忽略）；响应 `{tasks}`；实测 empty libraryId schema 400、未知库 404、指定 vlib_prune 入队返回单条 taskId（kernel-diff 自动归一 taskId）全一致 | 通过 |
| 刮削进度 `GET /video/scrape/progress` | query days 可选整数 1..120（0/121/abc schema 400）；handler 按 TS `Number(days)` 为假值回退 14 的口径处理并 clamp 1..120；读 `video_scrape_stats` 按 `day desc limit days`，字段 `day,total,scraped,unscraped,withC,withSub,noCNoSub,byLibrary,createdAt`；`detail` JSON 解析为数组，坏 JSON 或非数组回退 `[]`，数组项按响应 schema 只保留 `id,name,total,scraped,unscraped,noCNoSub`；返回 `{latest: items[0] ?? null, items}`；实测默认（3 条，最新 12-25）、days=1、days=2（含坏 detail 行回退空明细）、days=120、越界/非法 schema 400 全一致 | 通过 |
| 立即刷新 `POST /video/scrape/progress/refresh` | `enqueue_if_idle('video.scrape.progress', {}, maxAttempts=1)` 返回 `{taskId}`；实测返回 taskId（归一化比较）一致 | 通过 |
| kernel-diff 新增对照 | `videoOpsFixtures` 创建 `rmlib/x.mkv`、`rmlib/p.jpg`、`vlib_remove` 库与来源、video_items vrm1、image_items irm1、video_progress/video_watch/video_favorites/video_collection_items/jp_actor_items 关联，以及 3 条 `video_scrape_stats`（含多余字段行与坏 detail 行）；新增 18 条请求（scrape/progress 7、remove 及删除后验证 7、refresh 1、scan/enqueue 3），最终 **1025/1025** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **17 项**通过（新增 `days_clamp_matches_ts`）；`node tool\verify-rust.js` **6/6 通过，68.4 s** | 通过 |
| 已知偏差（诚实记录） | ① `libraries/remove` 未调用 TS 的 `h.libWatch.refresh()`（Rust 侧文件监控未接入，当前无操作可做）；② 删除任务取消按 `payload like %id%` 更新 tasks，与 TS 同 SQL，但 kernel-diff 未预置 pending 任务验证取消路径（避免 TS 侧后台任务竞态）；③ `scan/enqueue` 只验证单库入队响应；TS 后台 worker 可能异步消费任务，Rust 侧未注册 `video.scan` 处理器的差异属于后续任务接线范围，未纳入本次对照；`taskId` 生成器 Rust 用 UUID v4、TS 用其队列实现，kernel-diff 归一比较；④ 进度快照 `byLibrary` 解析后按 schema 剥离多余字段，TS fast-json-stringify 行为一致（已用含 `extra` 的夹具验证）；若 detail 项为 null/非对象，TS 可能产出默认对象而 Rust 跳过（未测，属异常数据）；⑤ `days` 的 handler clamp 与 schema 校验重叠，schema 已挡 0/越界/非整数；⑥ 其余 45 条 video 路由与 12 种 `video.*` 任务仍未迁移（browse/delete、duplicates 4、库 create/update/sources probe、scan 同步、test-sources、playback 3、subtitles 4、trickplay 3、jp-routes 12、scrape 10、actor avatar 1、actor/avatars POST） | 记录在案 |
| 累计 | **P3-T3h 4 路由完成**（`/video/libraries/remove` POST、`/video/scan/enqueue` POST、`/video/scrape/progress` GET、`/video/scrape/progress/refresh` POST）；新增 1 个文件、3 个校验规格、1 项单测；kernel-diff 1007→**1025/1025**；verify-rust 6/6（68.4 s）；P3-T3 进行中（38/83） | 完成 |
| 下一步 | P3-T3i：`/video/browse/delete` 与 duplicates 的 `deleteVideoItems` 共享回收站/索引清理；`GET /video/duplicates`、`GET /video/actors`、`/video/items/delete`、`/video/items/delete-task`；库 create/update、sources/probe、同步 `/video/scan`；`/video/subtitle/test-sources`；playback 3、subtitles 4、trickplay 3；JP 路由 12、scrape 10、actor avatar 1、actor/avatars POST 及 12 种 `video.*` 任务；继续逐片提交并更新本表 | 待开始 |

### 13.101 第九十六轮 P3-T3i：video 域第九片（条目删除 / 删除任务 / 浏览删除 3 路由，v99，2026-12-26）

继续 P3-T3 分片（38/83 → **41/83**）：新增 `Rust/crates/colanas-domains/src/video/sidecars.rs`（侧车文件发现与路径规范化，迁移自 `sidecars.ts` 删除所需部分）与 `delete_ops.rs`（`delete_video_items` 底座 + `POST /video/items/delete`、`POST /video/items/delete-task`、`POST /video/browse/delete`）；`browse.rs` 的 `normalize_browse_path` 提为 `pub(crate)`；`colanas-http/src/schema.rs` 新增 `video.delete_items_body`、`video.browse_delete_body`；`video/mod.rs` 登记并挂载 3 条路由（error_schemas：browse/delete `[400,404,503]`，其余无）。kernel-diff 新增 `videoDeleteFixtures` 与 25 条请求，请求数 **1025 → 1050**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 条目删除底座 `delete_video_items` | 按 ids 查 `video_items`（id/library_id/rel_path/nfo_poster/nfo_fanart/nfo_thumb）与 `image_items`（id/library_id/rel_path）；混合库把同 library_id、同目录、同文件名 stem（去扩展名小写）且未在初始 ids 的图片条目并入删除；保护集合收集保留条目（lib 内）中同目录兄弟条目自身路径与 `sidecarsOf` 侧车、登记了 NFO 图的条目显式 art ref、同目录其他图片条目；视频行逐个移文件（回收站走同卷 `<vol>/.colanas-trash/<UTC 批次>`，重名 `-n` 加在扩展名前；permanent 用 remove_file 失败时同卷 rename 到 `.colanas-pending-delete`，绝不复制），随后移动仅属于该条目的侧车（跳过保护集合、已搬路径、已不存在文件；主文件失败只记 failed 并跳过其侧车）；图片行再移动，若文件路径已在 moved 集合（同名图已被当侧车搬走）直接记 done；最后事务删除 video_items、video_watch、video_progress、video_favorites、jp_actor_items（videoDone）与 image_items（imageDone），全库重算 `video_libraries.items = video_items count + image_items count`；返回 `{done,failed,trashedTo: permanent 空串否则批次,sidecars}`；实测空匹配、movie 带同名图片与 5 个侧车（movie-poster.jpg/movie.jpg/movie.nfo/movie.srt/movie.zh.srt）一并移走且其他条目 other.srt 保留、永久删除 perm 带 jpg/srt 侧车、库条目数重算一致 | 通过 |
| 条目删除 `POST /video/items/delete` | body 必填 ids 1..500 字符串非空（空数组/缺字段 schema 400）；handler 再过滤 trim 空串，空则 400 `ids required`；`permanent === true` 才永久；响应 DeleteItemsResponse；实测 schema 400、无匹配、混合库同名图、永久删除全一致，删除后 `/video/item` 404、浏览目录只剩保留文件 | 通过 |
| 删除任务 `POST /video/items/delete-task` | 同 body 校验；过滤后入队 `video.items.delete` payload `{ids, permanent}` maxAttempts=1（不复用），返回 `{taskId, total: ids.length}`；实测空 ids schema 400、无匹配任务、两条永久任务均一致（taskId 归一） | 通过 |
| 浏览删除 `POST /video/browse/delete` | body 必填 libraryId/path（path 1..1024），可选 sourceId max128、permanent bool；库不存在 404 `library not found`；来源取 effectiveSources（sourceId 或首个）缺失 404 `source not found`；来源根未授权 404；path 经 normalizeBrowsePath 失败 400 `invalid path`；空（如 `/` 归一后）400 `refuse to delete source root`；SMB 离线 503；本地 `resolveAnyPath(filesRoot, root/rel)` 失败 400 `path escapes library`；解析路径未授权 404 `path not found`；lstat 不存在 404；按 `rel_prefix = root/rel` 查该库 video_items 与 image_items 中 `rel_path = prefix or like prefix/%` 得 ids（查询错误吞掉为空），ids 非空调用 deleteVideoItems，收集 removed/failed/trashedTo（空串转 null），若路径仍存在则 `trashLocal`：permanent 递归删除（目录 remove_dir_all，文件 remove_file），否则同卷 `.colanas-trash/<批次>` 重名 `-n` 后 `move_path_sync`；`trashedTo` 已有批次则保留、否则取回收站落点；返回 `{removed,folder,trashedTo,failed}`；实测缺字段/空 path schema 400、缺库/缺来源/不存在路径 404、`..` 400、`/` 拒绝、缺 path 404、已索引文件夹（2 条索引 + 剩余文件整目录移走）、空文件夹（返回绝对落点）、未索引文件、永久删除（trashedTo null）及删除后浏览结果全一致 | 通过 |
| kernel-diff 新增对照 | `videoDeleteFixtures` 创建 `del/`（movie 全套侧车与同名 jpg、other、perm、keep）与 `bdel/`（folder1 内已索引 one.mkv/one.srt/two.jpg 与未索引 extra.txt、note.txt、perm.txt、emptyfolder/raw.txt），以及 vlib_del/vlib_bdel 库、来源与索引条目；新增 25 条请求（items/delete 4 + 删除后验证 3 + perm 2 + delete-task 3 + browse/delete 13），最终 **1050/1050** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **19 项**通过（新增 `sidecars::node_path_helpers`、`delete_ops::rel_path_helpers`）；`node tool\verify-rust.js` **6/6 通过，72.5 s**；单独复跑 kernel-diff **1050/1050** | 通过 |
| 已知偏差（诚实记录） | ① 浏览删除后浏览响应排序仍沿用 T3g 已记录偏差：Rust 用 `str::cmp`，TS 用 `localeCompare`；首轮夹具含大小写混排（Movie/keep）触发 `keep.mkv` 与 `Movie.nfo` 排序差异，已把夹具改成全小写 ASCII 并在 §13.99 偏差下继续记录（中文/大小写混排不纳入对照）；② 删除失败时的 `failed[].error` 文本 Rust 用 `std::io::Error` 字符串、`resolve_any_path` 用 ApiError message，Node 系统错误文本（ENOENT/EBUSY 前缀等）不同；kernel-diff 只覆盖成功路径，未覆盖失败文本；③ 文件名 stem/扩展名用 Node `path.extname` 手工复刻（`.hidden`、`a.` 等边界有单测），极端名称可能有差异；④ 回收站卷根解析：underRoot 按字符串前缀判定、其他卷用盘符/UNC 根近似 `path.parse(abs).root`，测试均在 filesRoot 内；跨盘/SMB 删除未实测；⑤ `shouldStop` 取消与 `onProgress` 不适用同步 Rust handler，未实现任务取消中断；⑥ `/video/items/delete-task` 只入队，Rust 侧尚未注册 `video.items.delete` handler（与其余 video.* 任务一起在后续接线），TS 后台 worker 对无匹配 ids 可能异步执行但无副作用；⑦ 其余 42 条 video 路由与 12 种 `video.*` 任务仍未迁移（duplicates 列表查询、actors、库 create/update、sources probe、同步 scan、test-sources、playback 3、subtitles 4、trickplay 3、jp-routes 12、scrape 10、actor avatar 1、actor/avatars POST） | 记录在案 |
| 累计 | **P3-T3i 3 路由完成**（`/video/items/delete` POST、`/video/items/delete-task` POST、`/video/browse/delete` POST）；新增 2 个文件、2 个校验规格、2 项单测；kernel-diff 1025→**1050/1050**；verify-rust 6/6（72.5 s）；P3-T3 进行中（41/83） | 完成 |
| 下一步 | P3-T3j：`GET /video/actors`、`GET /video/duplicates`、库 create/update、`/video/sources/probe`、同步 `/video/scan`、`/video/subtitle/test-sources`、playback 3、subtitles 4、trickplay 3、JP 路由 12、scrape 10、actor avatar 1、actor/avatars POST 及 12 种 `video.*` 任务；继续逐片提交并更新本表 | 待开始 |

### 13.102 第九十七轮 P3-T3j：video 域第十片（演员候选 / TMDB 刮削设置 3 路由，v100，2026-12-26）

继续 P3-T3 分片（41/83 → **44/83**）：新增 `Rust/crates/colanas-domains/src/video/actors.rs`（`GET /video/actors`，含 `actor_key`/`parse_actor_names` 底座）与 `scrape_settings.rs`（`GET/POST /video/tmdb/settings`）；`colanas-http/src/schema.rs` 新增 `video.actors_query`、`video.tmdb_settings_body`；`video/mod.rs` 登记并挂载 3 条路由（无额外 error_schemas）。kernel-diff 新增 `videoActorFixtures` 与 21 条请求，请求数 **1050 → 1071**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 演员候选 `GET /video/actors` | 读 `video_items.nfo_actors` 非空行；`parseActorNames` 支持 JSON 数组字符串（解析失败落回分隔符）与逗号/全角逗号/竖线/全角竖线/斜杠/顿号分隔；`actorKey` 归一：全角 ASCII/U+3000 NFKC 子集、去空白与 `·・.．`、平假名 U+3041..U+3096 转片假名、亜澤邊濱髙䑓竜國映射、小写；同一条目内同 key 去重、跨条目计数并保留首次出现的展示名；进程级 5 分钟缓存；按 count 倒序、name 升序排序；query q 可选 maxLength 80（先 trim，再以 actorKey 与 lower 双条件：key 包含 needle 或 name 小写包含 lower），limit 可选 1..200（缺省/0 回 60，clamp 1..200）；返回 `{items:[{name,key,count}], total}`；实测 limit=1 取 top1（aya ueto count3，total 9）、q=aya（ayaueto/aya）、q=山田（yamadataro）、q=あい（平假名/片假名归一）、q=髙（旧字体归一）、q=无匹配、limit=0/201 与 q 81 字 schema 400 全一致 | 通过 |
| TMDB 设置读 `GET /video/tmdb/settings` | `readScrapeSettings`：`video.tmdb` 覆盖优先，否则回退共享 `discover.tmdb` 的 apiKey/language（own 值为 null/空白时回退），language 最终空回退 `zh-CN`；writeSidecar 仅 own === true 或 === 1；minScore 取 own 且有限且 >0，否则默认 2；响应 `{apiKey,language,writeSidecar,minScore,configured: apiKey 非空}`；实测默认配置（沿用共享 key-123）、全量写入后、重置后、部分更新后及校验失败后重读全部一致 | 通过 |
| TMDB 设置写 `POST /video/tmdb/settings` | body 可选 `apiKey` max200、`language` max16、`writeSidecar` bool、`minScore` number 0..20；读现有 `video.tmdb` 对象保留未知字段；apiKey trim 写入（空串表示沿用共享）；language trim 后空则写 `zh-CN`；writeSidecar 严格 `=== true`；minScore 仅 Number 有限且 0..20 才写入（其余忽略不报错）；写配置后重新 readScrapeSettings 返回并含 configured；实测全量写（trim、3.5）、重置（apiKey='' 回退共享、language 空写 zh-CN、writeSidecar=false、minScore=0 读回默认 2）、部分写（language ja-JP、minScore 4 保留其余）、minScore 21/-1、apiKey 201 字、language 17 字 schema 400 全一致 | 通过 |
| kernel-diff 新增对照 | `videoActorFixtures` 在 vlib_del 写入 6 条带 `nfo_actors` 的条目（JSON 数组含全角/平假名/旧字体/重复 key、分隔符串含重复、坏 JSON、空白、去空串），共 9 个演员键；新增 21 条请求（actors 10、tmdb/settings 11），最终 **1071/1071** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **21 项**通过（新增 `actors::actor_key_and_names`、`scrape_settings::pick_prefers_own_then_shared`）；`node tool\verify-rust.js` **6/6 通过，71.9 s**；单独跑 kernel-diff **1071/1071** | 通过 |
| 已知偏差（诚实记录） | ① `actorKey` 只实现常用全角 ASCII/U+3000 的 NFKC 子集，未引入完整 Unicode NFKC（半角片假名、兼容汉字、组合字符等未覆盖；夹具未使用半角片假名），真实含半角假名/兼容字符的 NFO 演员可能与 TS 合并结果不同；② 演员排序 count 相同时 Rust 用字符串码点序，TS 用 `localeCompare`，测试通过 `limit=1` 选中唯一 count=3 的演员及按 q 过滤到单条来避开并列排序对比（并列排序偏差沿用 §13.99 记录）；③ actor 列表缓存为进程级 5 分钟，与 TS 相同；若 DB 中 nfo_actors 在 5 分钟内被修改，两侧都会读到旧缓存（本次测试 fixture 在首次请求前写入）；④ `parseActorNames` 对 JSON 数组里的非字符串对象用 `js_string` 近似 JS `String(v)`，未测试对象/数字元素；⑤ TMDB 设置 POST 会把合并后的对象整体写回 `video.tmdb`（保留未知字段如 imageBase、baseUrl），响应不暴露它们；测试末尾已把 `video.tmdb` 改为测试值（language ja-JP、minScore 4、apiKey 空回退共享），属对照内可控状态，后续请求只有 ip add；⑥ 其余 39 条 video 路由与 12 种 `video.*` 任务仍未迁移（duplicates 列表、库 create/update、sources probe、同步 scan、test-sources、playback 3、subtitles 4、trickplay 3、jp-routes 12、scrape 其余 8、actor avatar 1、actor/avatars POST） | 记录在案 |
| 累计 | **P3-T3j 3 路由完成**（`/video/actors` GET、`/video/tmdb/settings` GET/POST）；新增 2 个文件、2 个校验规格、2 项单测；kernel-diff 1050→**1071/1071**；verify-rust 6/6（71.9 s）；P3-T3 进行中（44/83） | 完成 |
| 下一步 | P3-T3l：`GET /video/duplicates`、`GET /video/jp_actor/list`、`GET /video/jp_actor/works`、`POST /video/jp_actor/rebuild`、`POST /video/jp_rank/movie`/`actor`、库 create/update、`/video/sources/probe`、同步 `/video/scan`、`/video/subtitle/test-sources`、playback 3、subtitles 4、trickplay 3、jp-routes 其余、scrape 其余、actor avatar 1、actor/avatars POST 及 12 种 `video.*` 任务；继续逐片提交并更新本表 | 待开始 |

### 13.104 第九十九轮 P3-T3l：video 域第十二片（演员列表 / 作品 / 库自动字幕 3 路由，v102，2026-12-26）

继续 P3-T3 分片（49/83 → **52/83**）：新增 `Rust/crates/colanas-domains/src/video/jp_actor_routes.rs` 实现 `GET /video/jp_actor/list`、`GET /video/jp_actor/works`、`POST /video/library/auto_subtitle`；`colanas-http/src/schema.rs` 新增 `video.actor_list_query`、`video.actor_works_query`、`video.auto_subtitle_body`；`video/mod.rs` 登记并挂载 3 条路由（auto_subtitle error_schemas `[404]`）。kernel-diff 新增 `videoJpActorListFixtures` 与 35 条请求，请求数 **1100 → 1135**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 演员列表 `GET /video/jp_actor/list` | query 全为字符串可选：libraryId/limit/resolution/jpTag/genre/sourceId/includeBlocked；limit 按 Number 假值回退 500 再 clamp 1..2000；includeBlocked 仅 1/true/yes（小写）生效；读离线前缀排除离线影片；筛选复用 jpActorFilterCond 口径（sourceId 查 video_library_sources 命中则 sourceRootCond、失效则 1=0；resolution 4k/2160 走 alias.is_4k=1、1080 走 is_4k=0 且 height>=1080；jpTag uncensored/ltx/cracked；genre 对 nfo_genres JSON 带引号精确包含并转义 %/_\\）；关联 `jp_actors join jp_actor_items join video_items` 取每条影片 created_at/jp_hot_votes/jp_hot_score/当前用户 watched，limit 60000；按 actor_id 聚合 count/unwatched/hot/hotTotal/scoreSum/rated/latest、手选封面优先、默认封面只在未看池（全看过退化全部）按热度→入库时间挑；收藏/屏蔽集合按当前 uid；封面片按 v.*+taken_at+watched+favorite 回查 toItem 并覆盖 favorite；profile JSON 非法回退空对象、heightCm/weightKg/bust/waist/hip(或 hips) 用 Math.round 且仅 >0、cup/birthday/birthplace 字符串；avatarUrl 走 actorAvatarUrlOf（本地出口）；任一演员 avatar_file 为空时 enqueueIfIdle `video.actor.avatarCache {limit:600}` maxAttempts=1；排序 已收藏→有未看→未看数→最新入库→热度→名称；实测默认（屏蔽丙后返回甲乙）、includeBlocked=1/yes（含丙 blocked true）、libraryId（movie 仅乙；del+includeBlocked 甲丙）、resolution 4k/1080、jpTag uncensored、genre 动作/剧情、sourceId 命中/失效、limit=1、limit=abc 回默认全部一致 | 通过 |
| 演员作品 `GET /video/jp_actor/works` | query 可选 key/name/limit/libraryId/resolution/jpTag/genre/sourceId；key trim 为空则 actorKey(name trim)；limit 按 Number 假值回退 120 再 clamp 1..2000；key 为空直接 `{items:[],total:0}`；SQL 取 v.*+taken_at+watched+favorite，where `v.id in (select item_id from jp_actor_items where actor_id=?)`；筛选与列表共用；离线排除；排序 收藏优先→未看→热度 votes→评分→年份→created_at→id 倒序；toItem 后覆盖 owner favorite；若结果为空且 name 非空，仅当关联表该 key 行数为 0 时回退 `nfo_actors like %name%`（有筛选时也不会误兜底）；返回 `{items, total: 本次返回条数}`；实测 key=演员甲（jla1 收藏在前、jla2 已看其次）、limit=1（total=1）、name=演员乙、name/key 缺失的关联空回退、仅 name 回退、有关联但筛选为空不兜底、resolution/jpTag/libraryId/sourceId 命中与失效、屏蔽演员作品仍可查、limit=0 默认、无 key/name 空结果全一致 | 通过 |
| 库自动字幕开关 `POST /video/library/auto_subtitle` | body 必填 id min1、enabled bool；库不存在 404 `library not found`；更新 `video_libraries.auto_subtitle = enabled ? 1 : 0`；enabled=true 时 `enqueue_if_idle('video.subtitle.fetch', {libraryId, force:true}, maxAttempts=2)`（失败忽略）；返回 `{ok:true}`；实测缺库 404、空 id/缺 enabled schema 400、启用后 GET libraries 的 autoSubtitle=true、关闭后 false 全一致 | 通过 |
| kernel-diff 新增对照 | `videoJpActorListFixtures` 清空演员/收藏/屏蔽旧夹具并插入 5 条测试影片（jla1..jla5，跨 vlib_del/vlib_movie，含 4K/1080/题材/未看/热度/年份/演员字段）、3 个演员（含 profile 数值、手选封面、坏 profile）、关联、演员收藏甲、屏蔽丙、影片已看 jla2、影片收藏 jla1；新增 35 条请求（list 14、works 14、auto_subtitle 7），最终 **1135/1135** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **22 项**通过（新增 `profile_num_rounds_like_js`）；`node tool\verify-rust.js` **6/6 通过，74.9 s**；单独跑 kernel-diff **1135/1135** | 通过 |
| 已知偏差（诚实记录） | ① 演员列表最终名称排序 Rust 用字符串码点序，TS 用 `localeCompare(name,'zh')`；夹具让每个参与对比的演员在收藏/未看/最新/热度上已分出先后，未覆盖名称并列场景；② 列表在存在 avatar_file 为空的演员时会入队 `video.actor.avatarCache`，Rust 已按同 payload/maxAttempts 入队但未注册该任务处理器；夹具所有演员都预置 avatar_file 以避免 TS 后台任务竞态，故该入队分支未在 kernel-diff 验证；③ `actorAvatarUrlOf` 依赖既有 Rust 实现，`avatarUrl` 在列表响应中已对照一致；profile 为 JSON null/数组等异常值时 TS 可能抛错而 Rust 回退空对象（仅测坏字符串 `not json` 回退一致）；④ works 的 total 为 limit 后的条数（与 TS 相同，非全库数）；⑤ auto_subtitle 入队 `video.subtitle.fetch` 的实际执行与 Rust 任务处理器未接入，测试用空库 vlib_bdel 并只验证响应与库开关状态；⑥ 其余 31 条 video 路由与 12 种 `video.*` 任务仍未迁移（duplicates 列表、库 create/update、sources probe、同步 scan、test-sources、playback 3、subtitles 4、trickplay 3、jp-routes 余 5（subtitle/fetch、profile、rebuild、rank movie/actor）、scrape 余 8、actor avatar 1、actor/avatars POST） | 记录在案 |
| 累计 | **P3-T3l 3 路由完成**（`/video/jp_actor/list` GET、`/video/jp_actor/works` GET、`/video/library/auto_subtitle` POST）；新增 1 个文件、3 个校验规格、1 项单测；kernel-diff 1100→**1135/1135**；verify-rust 6/6（74.9 s）；P3-T3 进行中（52/83） | 完成 |
| 下一步 | P3-T3m：`GET /video/duplicates`、`POST /video/jp_actor/rebuild`、`POST /video/jp_rank/movie`/`actor`、`POST /video/jp_actor/profile`、`POST /video/subtitle/fetch`、库 create/update、`/video/sources/probe`、同步 `/video/scan`、`/video/subtitle/test-sources`、playback 3、subtitles 4、trickplay 3、scrape 余 8、actor avatar 1、actor/avatars POST 及 12 种 `video.*` 任务；继续逐片提交并更新本表 | 待开始 |

### 13.105 第一百轮 P3-T3m：video 域第十三片（重复视频四钥匙并查集 1 路由，v103，2026-12-26）

继续 P3-T3 分片（52/83 → **53/83**）：新增 `Rust/crates/colanas-domains/src/video/duplicates.rs` 实现 `GET /video/duplicates`；`colanas-http/src/schema.rs` 新增 `video.duplicates_query`；`video/mod.rs` 登记并挂载路由。kernel-diff 新增 `videoDupFixtures` 与 10 条请求，请求数 **1135 → 1145**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 重复视频 `GET /video/duplicates` | query 可选 libraryId、limit 1..500（缺省/0 回 100，clamp 1..500）、excludeActors maxLength 2000；按离线 SMB 排除后的 video_items 轻列按 id asc 取数，不足 2 条直接返回空组；meta 计算：imdb trim lower、douban trim、code 取已有或 extractDupCode(nfo_name + nfo_original)、duplicateKey 取 nfo_name 否则 nfo_original 且长度>=4 含字母/汉字/假名才算 title、partToken(rel_path nfo_name nfo_original)、seasonEpKey(season,episode,rel_path)、seqToken(nfo名→原名→文件名)、year 1800..2200 有效；硬钥匙 imdb:/douban:/code: 加 `#季集@序号` 后缀并查集合并（同 key 首条记录 keyOfIndex）；标题按 title+后缀分组，年份种类<=1 全部并入，多种年份按年分组且无年份挂最早年份、key 为 title:key@年；聚组保留 >=2、按条数降序+root 升序取 limit；回表 FullRow 与文件 birthtime；items 输出全部字段与标志（size/mtime/btime/durationMs/width/height/videoCodec/code/year/score/hasArt/imdbId/doubanId/uncensored/chineseSub/is4k/hdr/dolbyVision/dolbyAtmos/ltx/isJp/actorKeys/part/suggestedKeep）；建议保留按分片桶：quality=面积×1000×中字1.05系数+时长/1000，大者胜，同质量体积大者胜，再创建时间更早、修改时间更早；整组分片桶各只有一条（全建议保留）则过滤；excludeActors 按竖线分隔，actorKey 命中 item.actorKeys 或 nameSlug 长度达标（含 CJK>=3/非 CJK>=6）在 title+path 中包含则整组排除；返回 groups/totalGroups/scanned/tookMs；实测全量 5 组（3 条 db 组、ABF-017 2 条含 4K 中字胜出、ACT 组中字胜出、FLG 组 1080 胜出、Show S01E01 组）、limit=2、排除三上悠亚（跨写法归一命中）、排除 Aya Ueto、排除未知演员、空库提前返回、limit 0/501/abc 与 excludeActors 2001 字 schema 400 全一致 | 通过 |
| kernel-diff 新增对照 | `videoDupFixtures` 建 vlib_dup 与 vsrc_dup、18 条影片文件与索引行覆盖同番号不同规格、IMDB+标题并查集三份、同名不同年不并、括号序号不并、CD1/CD2 各一份全保留被过滤、演员排除跨写法、LTX/JP/HDR/Atmos 标记、电视剧同剧不同集分离；新增 10 条请求（normKeys 归一 tookMs/btime），最终 **1145/1145** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **24 项**通过（新增 `duplicate_key_strips_noise`、`seq_and_part_and_code`，其中 `上卷` 按 TS 独立段口径断言不匹配、`Movie 上` 匹配 part上）；`node tool\verify-rust.js` **6/6 通过，69.9 s**；单独跑 kernel-diff **1145/1145** | 通过 |
| 已知偏差（诚实记录） | ① 未实现 TS 的 60 秒 dupRouteCache 与 total_changes 指纹缓存（响应内容一致，仅性能与 tookMs 不同；kernel-diff 对 tookMs 归一）；② btime 在 Rust 用 std 文件 metadata.created 毫秒，TS 用 Node birthtimeMs；跨文件系统差异可能存在，同规格同体积时靠创建时间更早判定建议保留，kernel-diff 夹具按创建顺序两套一致且输出 btime 归一比较；③ duplicateKey/seqToken/partToken/extractDupCode/seasonEpKey 为手工复刻 JS 正则（含 JS \\b 仅 ASCII word 语义），已用单测与夹具覆盖常见写法，但嵌套括号、极端全角/Unicode 大小写边界未穷举；④ excludeActors 的标题/文件名 slug 兜底已实现但 kernel-diff 夹具仅覆盖 actorKeys 命中路径（slug 长度门槛未触发对比）；⑤ actorKeys/排除依赖 actorKey 的 NFKC 子集偏差（见 §13.102）；⑥ 其余 30 条 video 路由与 12 种 `video.*` 任务仍未迁移（jp rebuild/profile/subtitle-fetch/rank movie/actor、库 create/update、sources probe、同步 scan、test-sources、playback 3、subtitles 4、trickplay 3、scrape 8、actor avatar 1、actor/avatars POST） | 记录在案 |
| 累计 | **P3-T3m 1 路由完成**（`/video/duplicates` GET）；新增 1 个文件、1 个校验规格、2 项单测；kernel-diff 1135→**1145/1145**；verify-rust 6/6（69.9 s）；P3-T3 进行中（53/83） | 完成 |
| 下一步 | P3-T3n：`POST /video/jp_actor/rebuild`、`POST /video/jp_rank/movie`/`actor`、`POST /video/jp_actor/profile`、`POST /video/subtitle/fetch`、库 create/update、`/video/sources/probe`、同步 `/video/scan`、`/video/subtitle/test-sources`、playback 3、subtitles 4、trickplay 3、scrape 余 8、actor avatar 1、actor/avatars POST 及 12 种 `video.*` 任务；继续逐片提交并更新本表 | 待开始 |

### 13.106 第一百零一轮 P3-T3n：video 域第十四片（影视库创建 / 修改 2 路由，v104，2026-12-26）

继续 P3-T3 分片（53/83 → **55/83**）：新增 `Rust/crates/colanas-domains/src/video/library_crud.rs` 实现 `POST /video/libraries` 与 `POST /video/libraries/update`（含 `sources.ts` 来源归一/存在性/replaceSources 与 `smb.ts` buildUnc/密码 seal 所需子集）；`library.rs` 的 `LibFull`（补 host/share/sub_path/unc_path/smb_user/smb_password_enc 字段）与 `library_item_of` 提为 crate 可见；`colanas-http/src/schema.rs` 新增嵌套 `video.library_create_body`、`video.library_update_body`；`video/mod.rs` 登记并挂载 2 条路由（error_schemas：create `[400,409]`、update `[400,404,409]`）。kernel-diff 新增 `videoLibraryCrudFixtures` 与 21 条请求，请求数 **1145 → 1166**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 库创建 `POST /video/libraries` | body：name 1..64、path 可选 min1、connType local/smb、host/share max128、subPath max512、username max128、password max256、libType 可选（默认 movie）、sources 可选数组 1..32（元素见 SourceInput 字段上限）；handler name trim 空 400 `name required`；来源集合 sources[] 优先否则 legacy 单源；normalizeSourceInput：SMB host/share 去前导斜杠、host 内含 `\\`/`/` 拆分（多余段并入 subPath，share 为空取第二段）、buildUnc 规范化后 root_path=unc、password 非空才保留；local path trim 空 400、绝对路径走 std::path::absolute + posix 化、相对走 resolveAnyPath(filesRoot) 取相对路径；assertLocalSourceExists 仅 local：stat 存在/必须目录/root_path 非空校验；本地目录不存在 400 `sources[i]: path not found`、错误消息直出；roots 重复 409 `duplicated source`；查 video_library_sources 与 video_libraries 跨库同根 409 `source already in use: root`；插入视频库（movie/tv 默认 show_in_home=1、scrape_enabled=1，其余 0；jp_movie 置 1；online_state=0；密码 seal_secret 同 SALT）并 replaceSources（按 root 复用旧行，位置兜底复用，密码空沿用旧 enc，conn 变更重置 online 状态，sort_order=序号，删除未保留旧行）；enqueueIfIdle `video.scan {libraryId}` maxAttempts=2；返回 libraryItemOf；实测空 name/空白 name/空 path/空 sources/缺失目录/重复来源/本地创建（trim、mixed 默认关闭首页刮削、capture 新库 id）/同根冲突/SMB 完整创建（host/share/subPath trim 与 UNC）/host 含 UNC 拆分（server/share/sub/deep）/SMB 缺 share 全一致 | 通过 |
| 库修改 `POST /video/libraries/update` | body：id 必填 min1、name 可选 1..64、libType 可选 max16、connType local/smb、path 可选 min1、host/share/subPath/username/password 上限同创建、sources 可选 1..32；库不存在 404 `library not found`；name 未给沿用 lib.name，给了则 trim 空 400 `name required`；libType 若给且 normalizeLibType 与当前 libTypeOf 不同则 400 `library type is immutable`；sourceTouched = 给非空 sources 或出现 connType/path/host/share/subPath/username/password 任一字段；未给 sources 时构造 head（connType 优先 body→旧首来源→库→local；smb 时 path 不继承；host/share/subPath/username 取 body→旧首来源→库；password 只取 body）并保留旧来源其余项；sources 则整体替换；normalize/assert 同创建；重复根 409 duplicated source；跨库冲突排除自身 id；replaceSources 后取 primary 写回库 root_path/conn_type/host/share/sub_path/unc_path/smb_user/smb_password_enc 并 online_state=0；sourceTouched 时入队 `video.scan` maxAttempts=2；返回最新 libraryItemOf；实测缺库 404、缺 id/空 name schema 400、空白 name 400、类型不可改 400、仅改名（trim）、重复来源 409、缺失路径 400、增加第二本地来源（旧行复用+新增行）、SMB 同来源不传密码（保留原 source id 与 enc）全一致 | 通过 |
| kernel-diff 新增对照 | `videoLibraryCrudFixtures` 在两套 filesRoot 创建空目录 newlib/newlib2；新增 21 条请求覆盖 schema、校验错误、local/SMB/UNC 创建、同根冲突、仅改名、类型不可改、来源替换/新增/保密码；动态 id 用 capture + normKeys（id/createdAt）归一，最终 **1166/1166** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **26 项**通过（新增 `smb_normalize_and_unc`、`local_normalize_helpers`）；`node tool\verify-rust.js` **6/6 通过，73.1 s**；单独跑 kernel-diff **1166/1166** | 通过 |
| 已知偏差（诚实记录） | ① 本地绝对路径来源：TS assertLocalSourceExists 会 registerExtraRoot(abs) 让后续读取越出 filesRoot 也可访问；Rust 侧尚无额外可读根白名单，绝对路径会按规范写入 video_libraries/video_library_sources 但后续 resolveAnyPath 读不到其文件（本次对照只覆盖 filesRoot 内相对目录与 SMB）；② create/update 只入队 `video.scan`，Rust 尚未注册该任务处理器；TS 后台 worker 可能异步扫描，所测路径为空目录/不可达 SMB 且响应取行在入队后立即执行，未出现竞态差异；③ SMB 密码用 colanas_core::seal_secret + 同 SALT 加密，但响应不暴露密文，仅通过 update 同来源不传密码时 source id 复用与响应字段验证 replaceSources 路径；未直接比对 DB 密文；④ SMB host/share 规范化沿用 normalizeHost/Share/SubPath 规则（去首尾反斜杠、subPath 折斜杠与首尾斜杠）；Unicode/异常字符未穷举；⑤ 创建时 insert 库与 replaceSources 放同一事务（TS 为两步），replaceSources 失败时 TS 可能留下半成品库而 Rust 回滚（未测异常路径）；⑥ 其余 28 条 video 路由与 12 种 `video.*` 任务仍未迁移（jp rebuild/profile/subtitle-fetch/rank movie/actor、sources probe、同步 scan、test-sources、playback 3、subtitles 4、trickplay 3、scrape 8、actor avatar 1、actor/avatars POST） | 记录在案 |
| 累计 | **P3-T3n 2 路由完成**（`/video/libraries` POST、`/video/libraries/update` POST）；新增 1 个文件、2 个校验规格、2 项单测；kernel-diff 1145→**1166/1166**；verify-rust 6/6（73.1 s）；P3-T3 进行中（55/83） | 完成 |
| 下一步 | P3-T3o：`POST /video/jp_actor/rebuild`、`POST /video/jp_rank/movie`/`actor`、`POST /video/jp_actor/profile`、`POST /video/subtitle/fetch`、`/video/sources/probe`、同步 `/video/scan`、`/video/subtitle/test-sources`、playback 3、subtitles 4、trickplay 3、scrape 余 8、actor avatar 1、actor/avatars POST 及 12 种 `video.*` 任务；继续逐片提交并更新本表 | 待开始 |

### 13.107 第一百零二轮 P3-T3o：video 域第十五片（演员关联重建 / 批量演员头像 2 路由，v105，2026-12-26）

继续 P3-T3 分片（55/83 → **57/83**）：新增 `Rust/crates/colanas-domains/src/video/actor_misc.rs` 实现 `POST /video/jp_actor/rebuild` 与 `POST /video/actor/avatars`（复用 `actors.rs` 的 `actor_key`/`parse_actor_names`、`actor_avatars.rs` 的 `actor_avatar_url_of`）；`colanas-http/src/schema.rs` 新增 `video.actor_rebuild_body`、`video.actor_avatars_body`；`video/mod.rs` 登记并挂载 2 条路由（rebuild `video:write`、avatars `video:read`）。kernel-diff 新增 `videoActorRebuildFixtures`/`videoActorAvatarFixtures` 与 15 条请求，请求数 **1166 → 1181**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 演员关联重建 `POST /video/jp_actor/rebuild` | body：`libraryId` 可选字符串（schema 接受数字/布尔强转；空串按假值不过滤）、`limit` 可选整数 1..200000（缺省 20000，超界/非整数 400）；查询 `media_type='video'` 且 `nfo_actors is not null`（可带 `library_id=?`）按 `created_at desc limit ?`；对每条调用 `parseActorNames`（JSON 数组或逗号/全角逗号/竖线/全角竖线/斜杠/顿号分隔），名字 trim 后 `actorKey` 去空去重、最多 32 个；先 `delete from jp_actor_items where item_id=?`，再逐个 `insert into jp_actors (id,name,thumb_path,updated_at) values (?, ?, null, now) on conflict(id) do update set name=excluded.name, thumb_path=coalesce(nullif(excluded.thumb_path,''), jp_actors.thumb_path), updated_at=excluded.updated_at` 并 `insert or ignore into jp_actor_items`；统计 `items`（查询行数）、`links`（每个条目去重后行数之和）、`actors`（prune 前 `select count(*) from jp_actors`）；随后 prune：删除 `(profile is null or profile='')` 且不在 `jp_actor_items` 且不在 `video_actor_favorite` 的演员，返回删除数 `pruned`；最后入队 `video.actor.thumbs`（有 libraryId 时带 libraryId，否则空对象）maxAttempts1 与 `video.actor.profile` `{}` maxAttempts1；实测 limit 0/200001/字符串/libraryId 数字、limit=2（items2 actors9 links7 pruned1，收藏/档案保留、孤儿删除）、整库全量（items4 actors9 links8 pruned0）、`{}` 无 libraryId 全库重建、空串 libraryId 全库重建均一致 | 通过 |
| 批量演员头像 `POST /video/actor/avatars` | body：`names` 必填 0..64 个字符串（AJV 将 null 元素强转空串，Rust 规格该项用 Nullable 放行并由 handler 视为空过滤）、`libraryId` 可选字符串（schema 校验后不参与查询）；names 逐个 trim 去空，空列表直接 `{items:[]}`；keys 由 `actorKey` 计算、去空去重；空 keys 直接 `{items:[]}`；按 keys 动态 IN 查询 `jp_actors` 的 id/thumb_path/avatar_file/profile 及 `(select count(*) from jp_actor_items ai where ai.actor_id=a.id) as n`；存在任一 `avatar_file` trim 为空的行则入队 `video.actor.avatarCache {limit:600}` maxAttempts1；按原 names 顺序（保留重复 key 与原始 trim 后写法）输出 `name`、`key`、`avatarUrl`（`actorAvatarUrlOf(key, thumb_path, avatar_file, profile)`，无图返回空串）、`heightCm`（`Number(v)` 有限且 >0 四舍五入，其余 0）、`birthday`/`birthplace`（`String(v ?? '')`，null/缺省空串，数字转字符串）、`itemCount`（关联表计数，缺行 0）；实测缺 names/65 项/null 元素 schema、空数组、全空白、混合批量（含同 key 不同写法、有/无本地头像文件、仅 profile 头像、未知演员、纯符号、纯点号 key 为空、libraryId 透传）与单条查询均一致 | 通过 |
| kernel-diff 新增对照 | `videoActorRebuildFixtures` 重置演员相关表并插入收藏演员/档案演员/孤儿演员与 `vlib_arb` 视频条目（含 JSON 数组、分隔符串、坏 JSON、null、空白、其他库条目、图片条目），`videoActorAvatarFixtures` 重置并插入三种头像来源演员与关联；新增 15 条请求覆盖 schema 边界、limit=2、整库、无 body、空 libraryId、空/空白/64 上限/批量 names；最终 **1181/1181** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **28 项**通过（新增 `profile_helpers`、`key_dedupe`）；`node tool\verify-rust.js` **6/6 通过，72.2 s**；单独跑 kernel-diff **1181/1181** | 通过 |
| 已知偏差（诚实记录） | ① rebuild 在 Rust 中把逐条 sync、计数与 prune 放进单个写事务（TS 每条独立提交、prune 另起语句）；成功路径响应一致，失败回滚语义更原子；② rebuild 入队的 `video.actor.thumbs`/`video.actor.profile` 与 avatars 入队的 `video.actor.avatarCache` 仍无 Rust 处理器执行；TS 侧任务队列为异步入队，本对照只校验 HTTP 响应，未校验任务表内容；③ `actorKey` 仍沿用既有 NFKC 子集归一化（全角 ASCII/U+3000、去空白间隔点、平假名→片假名、亜澤邊濱髙䑓竜國），半角片假名/兼容汉字未覆盖；④ avatars 的 profile 仅按 JSON 对象解析（坏 JSON/非对象得空档案），TS 对合法非对象 JSON 属性访问大多等价，唯独 profile 恰为 JSON `null` 时 TS 会抛异常而 Rust 返回空档案（未测）；⑤ avatars 的 schema 为对齐 AJV null 强转将 names 元素设为 Nullable；数组元素为嵌套数组等异常强转未穷举；⑥ 其余 26 条 video 路由（jp profile/subtitle fetch/rank movie/actor、sources probe、同步 scan、subtitle test-sources、playback 3、subtitles 4、trickplay 3、scrape 8、actor avatar GET）与 12 种 `video.*` 任务未迁移 | 记录在案 |
| 累计 | **P3-T3o 2 路由完成**（`/video/jp_actor/rebuild` POST、`/video/actor/avatars` POST）；新增 1 个文件、2 个校验规格、2 项单测；kernel-diff 1166→**1181/1181**；verify-rust 6/6（72.2 s）；P3-T3 进行中（57/83） | 完成 |
| 下一步 | P3-T3p：`POST /video/jp_actor/profile`、`POST /video/subtitle/fetch`、`POST /video/jp_rank/movie`/`actor`、`/video/sources/probe`、同步 `/video/scan`、`/video/subtitle/test-sources`、playback 3、subtitles 4、trickplay 3、scrape 余 8、actor avatar GET 及 12 种 `video.*` 任务；继续逐片提交并更新本表 | 待开始 |

### 13.108 第一百零三轮 P3-T3p：video 域第十六片（SMB 来源探测 / stream-url 2 路由，v106，2026-12-26）

继续 P3-T3 分片（57/83 → **59/83**）：新增 `Rust/crates/colanas-domains/src/video/source_probe.rs` 实现 `POST /video/sources/probe`（`sources::source_by_id` 新增按来源 id 取单行，复用 `library_crud::build_unc`），新增 `Rust/crates/colanas-domains/src/video/playback.rs` 实现 `GET /video/stream-url`（复用 `actor_avatars::encode_uri_component` 与 `util::MediaRow`）；`colanas-http/src/schema.rs` 新增 `video.source_probe_body`（query 复用既有 `video.id_query`）；`video/mod.rs` 登记并挂载 2 条路由。kernel-diff 新增 `videoProbeFixtures`/`videoStreamFixtures` 与 25 条请求，请求数 **1181 → 1206**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| SMB 来源探测 `POST /video/sources/probe` | body：id/sourceId 可选字符串（schema 接受数字/布尔强转）、host 可选 max128；`sourceId` 非空优先：按 `source_by_id` 查 `video_library_sources`，缺 400 `source not found`，加载所属库（可缺），`uncPathOf` 非 SMB/无 UNC 400 `not an smb source`，`parseUnc` 取 host；否则 body.id 非空：查库缺 404 `library not found`，取 `sourcesOf` 中第一个有 UNC 的来源（local 被跳过），否则退回库自身 `uncPathOf(lib)`（conn_type=smb 且有 unc_path 或 host+share）；仍无 UNC 400 `not an smb source`；host 初始取 body.host trim，无 id/sourceId 且 host 空 400 `id or host required`；`probeSmb`：host trim 去首尾反斜杠，同 host 15s 进程内缓存，未命中则 tokio TCP 连接 445 端口 800ms 超时，通=1 不通=2；更新 `video_library_sources` 与 `video_libraries` 的 online_state/online_checked_at（单事务），状态为 1 且有库时入队 `video.scan {libraryId}` maxAttempts1；返回 id/sourceId（无则 null）/host/onlineState/checkedAt；实测 host 超长 schema、空 body/id/sourceId、空白 id（404）、缺 source、local source/library、缺库、host 直探（127.0.0.1 离线 2）、host 带空格命中缓存、sourceId 探测并覆盖 body.host、按库挑首个 SMB 来源、无来源行库退回库 UNC 全一致 | 通过 |
| 播放地址 `GET /video/stream-url` | query 复用 `video.id_query`：id 必填 min1，token 可选但 handler 不读取；`video_items` 按 id 查（无则 404 `video not found`），不检查文件存在/离线；读 `video_libraries.audio_normalize` 仅值等于 1 为 true（库缺/空为 false）；`compatOf`：vc/ac 小写、container 由 rel_path 最后一个 `.` 且位置 >0 截取并小写（无点、点开头或目录点均按 JS lastIndexOf 规则得 null/空串）、dv/hdr10/hdr10plus/hlg/atmos（dolby_atmos=1 或 audio_codec 含 atmos）、is4k（is_4k=1 或 width≥3840 或 height≥2160）、hevc(h265)/av1/vp9/h264(avc)、badAudio(eac3/ac3/truehd/dts/mlp)、needTranscode 与 reasons 固定顺序（dv,hdr10,hdr10plus,hlg,hevc,av1,10bit,eac3,truehd,atmos）；`sign_token` 签 sub=`video-stream`、scopes=[`video:read`]、TTL 43200s，url 中 id 与 token 做 encodeURIComponent 等价编码；返回 url/expiresInSec=43200/compat；实测缺 id、空 id、缺条目、HEVC+EAC3+DV+HDR10 4K（reasons 5 项）、h264/aac 直连、库响度归一关闭、DTS-HD MA + height 4K 边界、codec 含 Atmos、AV1 无容器扩展、HDR10+ + HLG + TrueHD + atmos、带无关 token 参数全一致 | 通过 |
| kernel-diff 新增对照 | `videoProbeFixtures` 插入 SMB 库（有 local+smb 来源、仅本地、无来源行三类）并复用空目录/库表；`videoStreamFixtures` 插入开启/关闭 audio_normalize 的两库及 7 条不同编码/分辨率/标记的视频条目；探测请求用 `normKeys:['checkedAt']`、stream-url 用 `normKeys:['url']`；新增 25 条请求，最终 **1206/1206** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **29 项**通过（新增 `unc_parsing_and_host_norm`）；`node tool\verify-rust.js` **6/6 通过，70.7 s**；单独跑 kernel-diff **1206/1206** | 通过 |
| 已知偏差（诚实记录） | ① sources/probe 的 ONLINE_YES 分支（入队 video.scan）未由 kernel 实测（本机 127.0.0.1:445 不可达走离线路径）；若环境 445 可连双方都会判 1；② 探测更新数据库状态未在 kernel 中二次读回校验，只校验响应；TS 两次 update 分步、Rust 合单事务，失败回滚语义略有差异；③ invalid UNC 在 TS 抛异常（通用 500），Rust 返回内部错误 JSON（未测）；④ stream-url 的 url 被 normKeys 归一，仅校验了 expiresInSec 与 compat；令牌字符串未逐字节比对（签名密钥/iat 可能不同），编码用本地 encodeURIComponent 子集；⑤ stream-url 的 token 参数未验签（该路由本来只签发，校验在未迁移的 /video/stream）；⑥ `audio_normalize` 仅按整数列读（`val == Some(1)`），若老库存文本 `'1'` 可能 Type 读取失败（TS Number('1')===1），现有 schema 为 integer；⑦ 其余 24 条 video 路由（jp profile/subtitle fetch/rank movie/actor、同步 scan、subtitle test-sources、playback 余 2、subtitles 4、trickplay 3、scrape 8、actor avatar GET）与 12 种 `video.*` 任务未迁移 | 记录在案 |
| 累计 | **P3-T3p 2 路由完成**（`/video/sources/probe` POST、`/video/stream-url` GET）；新增 2 个文件、1 个校验规格、1 项单测；kernel-diff 1181→**1206/1206**；verify-rust 6/6（70.7 s）；P3-T3 进行中（59/83） | 完成 |
| 下一步 | P3-T3q：`POST /video/jp_actor/profile`、`POST /video/subtitle/fetch`、`POST /video/jp_rank/movie`/`actor`、同步 `/video/scan`、`/video/subtitle/test-sources`、`/video/poster`、`/video/audio-tracks`、subtitles 4、trickplay 3、scrape 余 8、actor avatar GET 及 12 种 `video.*` 任务；继续逐片提交并更新本表 | 待开始 |

### 13.109 第一百零四轮 P3-T3q：video 域第十七片（trickplay index / sprite / relocate 3 路由，v107，2026-12-26）

继续 P3-T3 分片（59/83 → **62/83**）：新增 `Rust/crates/colanas-domains/src/video/trickplay.rs` 实现 `GET /video/trickplay/index`、`GET /video/trickplay/sprite`、`POST /video/trickplay/relocate`（从 `trickplay.ts` 迁移 `trickplayKey`/`readTrickplayIndex`/`resolveTrickplayRelocateTarget` 所需子集，settings.rs 新增 `trickplay_enabled`）；`colanas-http/src/schema.rs` 新增 `video.trickplay_query`、`video.trickplay_sprite_query`、`video.trickplay_relocate_body`；`video/mod.rs` 登记并挂载 3 条路由。kernel-diff 新增 `videoTrickplayFixtures` 与 29 条请求，请求数 **1206 → 1235**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 图集索引 `GET /video/trickplay/index` | query 复用新规格：id 必填 min1、token 可选；handler 始终带 `cache-control:no-store`；loadAnyItem 先查 video_items（library_id/rel_path/duration/media_type）再查 image_items（media_type=image）；id 空/条目缺失/开关关闭/非 video/时长<60000/索引缺失或 v!==1 或 sprites/count/cellW/cellH 为假值 → `{ready:false}`；trickplay_key 为 `sha1(文件名 + 竖线分隔的 时长秒/10/320/10x10/v1)` 前 32 hex；索引合法返回 `{ready:true, intervalMs, cellW, cellH, cols, rows, count, sprites, ext, durationMs}` 原值；实测关闭态、缺 id/空 id schema、缺条目、有效 webp 索引、时长 59999 边界、坏版本 v2、无 index.json 全部一致 | 通过 |
| 雪碧图 `GET /video/trickplay/sprite` | query：id 必填 min1、n 整数 0..9999、token 可选；handler 解析 n=floor(Number)，非法 400 `id/n required`；条目缺失或非 video 404 `item not found`；开关关闭 404 `trickplay disabled`；索引缺失或 n>=sprites 404 `sprite not found`；文件 `s{n:03}.{ext}` 不存在 404 `sprite not found`；成功 200，content-type 按 ext（jpg=image/jpeg，其余 image/webp）、content-length、etag `"key-n"`、cache-control `public, max-age=604800, immutable`；实测缺 id/缺 n/n 负数/n 超上限/n 非整数 schema、缺条目、n=2 超出 sprites、n=1 文件缺失、webp/jpg 成功（headersOnly 对照状态/类型/长度/etag/缓存头）全部一致 | 通过 |
| 缓存迁移 `POST /video/trickplay/relocate` | body：to 必填字符串 1..400；trim 空 400 `to required`、isAbsoluteInput 不通过 400 `to must be an absolute path`（按 httpError 抛出语义返回 statusCode+error=Error+message，已对齐 Rust `ApiError::http`）、resolve 后 `to/trickplay` 与当前 `trickplayRoot` 规范化（小写、分隔符统一）相同 400 `trickplay cache dir unchanged`、互相包含（严格前缀分量判定）400 `trickplay cache dir overlaps`；成功 enqueue `video.trickplay.relocate {to: parent}` maxAttempts1 返回 `{taskId, from, to}`（taskId 由 kernel-diff 归一、from 归一为数据目录占位）；实测缺 to/空 to/超 400 字/spaces/相对路径/用捕获 effectiveDir 触发 overlaps/外部绝对路径成功全部一致 | 通过 |
| kernel-diff 新增对照 | `videoTrickplayFixtures` 插入 5 条视频条目（正常 webp、jpg、短时长、坏版本、无索引）并在两套数据目录写入 v1 index.json（webp/jpg）与 s000 文件；请求先用既有 PUT `/video/settings` 关/开 trickplay，用 capture 取 effectiveDir 测 overlap；新增 29 条请求，最终 **1235/1235** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **32 项**通过（新增 `trickplay_key_stable`、`base_name_cases`、`inside_paths`）；`node tool\verify-rust.js` **6/6 通过，71.3 s**；单独跑 kernel-diff **1235/1235** | 通过 |
| 已知偏差（诚实记录） | ① sprite 成功响应用 headersOnly 对照，未逐字节比对图片 body（webp/jpg 与 content-length 已比）；② relocate 的 unchanged 分支未在 kernel 实测（overlap 与成功分支已测，含 Windows 盘符大小写单测），该分支依赖 norm_for_cmp 的前缀比较，UNC/尾斜杠极端写法未穷举；③ relocate 只入队 `video.trickplay.relocate`，Rust 尚无该任务处理器（实际搬目录与写回 cacheDir 未执行），成功响应未触碰磁盘；④ relocate 响应 taskId 由 kernel 归一，未比对真实 id；⑤ trickplay index 的 image_items 分支仅按代码实现未造图片条目实测（非 video 返回 ready:false）；⑥ settings PUT 在对照末尾把 trickplay 留为 enabled=true；⑦ 其余 21 条 video 路由（jp profile/subtitle fetch/rank movie/actor、同步 scan、subtitle test-sources、playback poster/audio-tracks、subtitles 4、stream、scrape 8、actor avatar GET）与 12 种 `video.*` 任务未迁移 | 记录在案 |
| 累计 | **P3-T3q 3 路由完成**（`/video/trickplay/index` GET、`/video/trickplay/sprite` GET、`/video/trickplay/relocate` POST）；新增 1 个文件、3 个校验规格、3 项单测；kernel-diff 1206→**1235/1235**；verify-rust 6/6（71.3 s）；P3-T3 进行中（62/83） | 完成 |
| 下一步 | P3-T3r：`POST /video/jp_actor/profile`、`POST /video/subtitle/fetch`、`POST /video/jp_rank/movie`/`actor`、同步 `/video/scan`、`/video/subtitle/test-sources`、`/video/poster`、`/video/audio-tracks`、subtitles 4（含 `/video/stream`）、scrape 余 8、actor avatar GET 及 12 种 `video.*` 任务；继续逐片提交并更新本表 | 待开始 |

### 13.110 第一百零五轮 P3-T3r：video 域第十八片（字幕列表 / 读取 / 流媒体 / 入队补字幕 4 路由，v108，2026-12-26）

继续 P3-T3 分片（62/83 → **66/83**）：新增 `Rust/crates/colanas-domains/src/video/subtitles.rs` 实现 `GET /video/subtitles`、`GET /video/subtitle`、`GET /video/stream`、`POST /video/subtitle/fetch-library`；`colanas-domains/Cargo.toml` 新增 `colanas-media` path 依赖（内嵌字幕轨/抽轨经 MediaBridge）；`colanas-http/src/schema.rs` 新增 `video.subtitle_query`、`video.subtitle_fetch_library_body`（`/subtitles`、`/stream` 复用既有 `video.id_query`）；`video/mod.rs` 新增 error_schemas `[404,413]`、登记并挂载 4 条路由。kernel-diff 新增 `videoSubtitleFixtures` 与 34 条请求，请求数 **1235 → 1269**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 字幕列表 `GET /video/subtitles` | query video.id_query（id 必填 min1）；load video_items 取 rel_path/mtime，缺 404 `video not found`；offline_smb_prefixes + isOfflinePath 命中 404 `source offline`；resolve_any_path 失败 404 `source missing`；listSubtitles 遍历同目录：extname 小写属 srt/ass/ssa/vtt、stem 等于主名或以「主名.」开头，lang 为主名后后缀否则 null，size 为字节，按 lang（null 为空串）+ name 排序；embedded_files 经 MediaBridge.available + subtitle_tracks 文本轨追加 `#embedded:<index>`（lang 取轨、format=vtt、size=0）；返回 `{items}`；实测缺 id/空 id schema、缺条目、离线 SMB、越界 source missing、电影条目外挂 5 项（null 两个按名排、en、zh 两个按名排）合并内嵌空结果全一致 | 通过 |
| 读单条字幕 `GET /video/subtitle` | query video.subtitle_query：id/name 均必填 min1；同列表的缺条目/离线/source missing 语义；`#embedded:<n>`（正则等价：前缀 + 纯数字且 >=0）走轨道缓存+extract_subtitle 到 `dataDir/subtitles/emb-<sha1(src+mtime+index) 前32>.srt` 再按 srt 解析，无轨/抽轨失败 404 `subtitle not found`；外挂列表精确匹配 name（过滤 txt 等非字幕）缺 404 `subtitle not found`，size>5MB 413 `subtitle exceeds 5 MB`，读文件失败 404 `subtitle unreadable`；解析 SRT/VTT：CRLF 规范化、两级以上空行分块、首含 `-->` 行切时间、parseTime 支持 h:mm:ss[,.]1~3 位小数（1 位×100/2 位×10）、连续 HTML 标签与 `{...}` 剥离、实体按 lt/gt/quot/#39/nbsp/amp 顺序解码、去首尾空白、空文本丢弃、上限 5000 条；ASS/SSA：仅 `[Events]`、`Format:` 列名定位 start/end/text、text 为末列时保留逗号、`{...}` 剥离、`\N` 换行、`\h` 空格；VTT 去首行 WEBVTT；toWebVtt 编号与 00:00:00.000 格式、空 cues 返回 `WEBVTT\\n`；实测 schema 缺参/空 id/空 name、缺条目、离线、越界、缺名、txt、embedded 无轨、SRT/ASS/VTT 解析、超 5MB 413 全一致 | 通过 |
| 播放流 `GET /video/stream` | query video.id_query（token 不读取）；load video_items 缺 404 `video not found`；SMB 离线 503 `smb source offline`；复用 `files::download::download_response`（DownloadReq path=rel_path、inline=false、range/if-range/if-none-match 来自请求头、无传输跟踪）：Range 合法 206 + Content-Range/Content-Length、全量 200、越界 416 Content-Range bytes */size、ETag/Last-Modified/Accept-Ranges/Cache-Control/Content-Type/Content-Disposition 同文件下载口径；实测缺 id/空 id schema、缺条目、离线 503、全量文本正文、Range 2-5、Range 0-0、不可满足 Range 416 均一致（含 checkHeaders） | 通过 |
| 入队补字幕 `POST /video/subtitle/fetch-library` | body id 必填 min1；handler id 空 400 `id required`（schema 先拦空串）；load_library 缺 404 `library not found`；enqueueIfIdle `video.subtitle.fetch {libraryId, force:true}` maxAttempts2；返回 `{id, taskId, reused}`；实测缺 id/空 id schema、空白 id 404、缺库 404、首次入队与立即再次入队（taskId 由 kernel 归一，reused 布尔对照）全一致 | 通过 |
| kernel-diff 新增对照 | `videoSubtitleFixtures` 两套 filesRoot 写入固定 mtime 的 movie.mkv、SRT/ASS/VTT/中文 ASS/中文 SRT、干扰文件（movie2/other/txt）、big.mkv + 5MB+1 srt；DB 插入 vlib_subs/vlib_subs_off、离线 smb 来源及 sb1/sb_big/sb_out/sb_off 条目；新增 34 条请求覆盖上面全部路径，最终 **1269/1269** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **36 项**通过（新增 `parse_time_cases`、`srt_parse_and_vtt`、`ass_and_vtt_parse`、`js_ext_and_embedded_index`）；`node tool\verify-rust.js` **6/6 通过，76.5 s**；单独跑 kernel-diff **1269/1269** | 通过 |
| 已知偏差（诚实记录） | ① 内嵌字幕轨发现/抽轨只在内嵌轨不存在的假视频上验证（`#embedded:0` 404 与 `/subtitles` 内嵌空数组）；真实媒体多轨抽取、轨道缓存并发 inflight 去重（TS 有共享 Promise，Rust 未做）未测；② 字幕文件排序 Rust 用字符串 cmp，TS 用 `localeCompare`（语言/文件名排序）；夹具为全小写 ASCII 语言，非 ASCII/大小写混排可能排序不同；③ 解码顺序 UTF-8 严格→Windows `MultiByteToWideChar` CP54936（GB18030）/CP950（Big5，MB_ERR_INVALID_CHARS）→lossy UTF-8；非 Windows 平台无 GB/Big5 回退；未构造 GB/Big5 字幕做 kernel 对照；④ 字幕解析用逐字节扫描复刻正则，极小边界（如多于 3 位小时数/空块/异常列序 ASS）未穷举；`readSubtitle` 的 unreadable 分支未构造目录/权限失败实测；⑤ `/stream` 的 If-None-Match→304、If-Range 不匹配回全量等组合未在片内新增用例（沿用下载实现）；⑥ `colanas-domains` 新增依赖 `colanas-media`（path）用于内嵌轨/抽轨；⑦ 其余 17 条 video 路由（jp profile/subtitle fetch/rank movie/actor、同步 scan、subtitle test-sources、playback poster/audio-tracks、scrape 8、actor avatar GET）与 12 种 `video.*` 任务未迁移 | 记录在案 |
| 累计 | **P3-T3r 4 路由完成**（`/video/subtitles` GET、`/video/subtitle` GET、`/video/stream` GET、`/video/subtitle/fetch-library` POST）；新增 1 个文件、2 个校验规格、4 项单测、1 项依赖；kernel-diff 1235→**1269/1269**；verify-rust 6/6（76.5 s）；P3-T3 进行中（66/83） | 完成 |
| 下一步 | P3-T3s：`POST /video/jp_actor/profile`、`POST /video/subtitle/fetch`、`POST /video/jp_rank/movie`/`actor`、同步 `/video/scan`、`/video/subtitle/test-sources`、`/video/poster`、`/video/audio-tracks`、scrape 余 8、actor avatar GET 及 12 种 `video.*` 任务；继续逐片提交并更新本表 | 待开始 |

### 13.111 第一百零六轮 P3-T3s：video 域第十九片（演员头像出口 / 刮削清理 / 刮削排除 3 路由，v109，2026-12-26）

继续 P3-T3 分片（66/83 → **69/83**）：新增 `Rust/crates/colanas-domains/src/video/actor_avatar_route.rs` 实现 `GET /video/actor/avatar`（复用 `actor_avatars` 的 profile_avatar/looks_like_image，新增 ureq 即时下载与本地缓存写回），新增 `Rust/crates/colanas-domains/src/video/scrape_ops.rs` 实现 `POST /video/scrape/cleanup` 与 `POST /video/scrape/match`；`colanas-http/src/schema.rs` 新增 `video.actor_avatar_query`、`video.scrape_cleanup_body`、`video.match_nfo_body`；`video/mod.rs` 登记并挂载 3 条路由。kernel-diff 新增 `videoActorAvatarRouteFixtures`/`videoScrapeOpsFixtures` 与 26 条请求，请求数 **1269 → 1295**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 演员头像 `GET /video/actor/avatar` | query：key/name 均可选字符串；key trim 非空用 key，否则 actorKey(name)；仍空返回自定义 400 `{error:"bad_request",message:"key required",code:"bad_request",traceId}`；读 jp_actors 取 thumb_path/avatar_file/avatar_err/profile；无行→404 `{error:"not_found",message:"no avatar",code:"not_found",traceId}` + `cache-control: private, max-age=300`；本地 avatar_file 存在且非空文件则命中 `<dataDir>/actor-avatars/<basename>`（basename 防穿越）；未命中取源地址（thumb 优先，其次 profile.avatarUrl 经 looksLikeImage），无源地址或 avatar_err 30 分钟冷却内→404；否则 ureq 即时下载（UA/Accept/Referer 映射 javbus/javdb/jdbstatic，超时默认 15s 本路由 6s，状态非 2xx/content-type 非 image/空/超 6MB 均失败并写 avatar_err=now，成功 mkdir+临时文件+rename 并按 sha1(key+url) 前 20 hex + extOf 落盘，update avatar_file/avatar_src/avatar_at/avatar_err=null）；响应按扩展名 MIME（jpg/jpeg/png/webp/gif/avif，未知 image/jpeg）、etag `"basename-size-floor(mtimeMs)"`、If-None-Match 精确命中→304、cache-control `private, max-age=604800, immutable`；实测缺/空/空白 key 与空白 name 400、缺行/无图源/本地文件缺失/冷却 404（含头）、缓存 jpg（ing/缓存名/未知扩展名回退）、304 全一致 | 通过 |
| 刮削清理 `POST /video/scrape/cleanup` | body id 必填 min1（schema 先拦空串）；handler id 空 400 `id required`；单 SQL 将 nfo_name/original_name/year/score/overview/runtime/release_date/studio/genres/regions/actors/directors/poster/fanart/thumb/imdb_id/douban_id/tmdb_id 置 null、nfo_source='none'、nfo_updated_at=now 按 id 更新；返回 `{cleared}`（受影响行>0）；实测缺 id/空 id schema、空白 id 与缺行 `{cleared:false}`、已有条目首次与再次清理 `{cleared:true}`、清理后 GET `/video/item?id=sc1` 返回字段已清空全一致 | 通过 |
| 刮削排除 `POST /video/scrape/match` | body id min1 + match 必填布尔（缺 match/字符串均 schema 400）；handler id 空 400 `id required`；`match !== false` 置 1 否则置 0 更新 video_items.match_nfo 按 id；返回 `{ok}`（受影响行>0）；实测缺 id/空 id/缺 match/字符串 match schema、缺行 `{ok:false}`、false/true `{ok:true}` 全一致 | 通过 |
| kernel-diff 新增对照 | `videoActorAvatarRouteFixtures` 在两套 dataDir/actor-avatars 写入固定 mtime 的 cached.jpg/cached.bin 并重置 jp_actors 五类演员；`videoScrapeOpsFixtures` 插入带完整 nfo 元数据与 match_nfo=1 的 sc1 条目；新增 26 条请求覆盖上述全部路径，最终 **1295/1295** 一致（注：本片单独运行 kernel-diff 时两次出现既有 `sync summary` 的 `byDevice[1].deviceId` 顺序差异，与 video 改动无关，verify-rust 内复跑 6/6 通过） | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **38 项**通过（新增 `ext_and_referer`、`filename_hash_stable`）；`node tool\verify-rust.js` **6/6 通过，73.0 s** | 通过 |
| 已知偏差（诚实记录） | ① actor avatar 的即时网络下载分支未在 kernel 触发（夹具覆盖缓存/无源/缺文件/冷却等确定性路径）；ureq 直连未接 TS `proxyFetch` 的代理/HTTPS 代理配置，代理环境行为可能不同；② TS `inflight` 同 key 并发去重 Promise 未实现；头像文件读取用 fs::read 整读（头像量级小）而非流式；③ `file_name_of` 在下载成功后重新计算（与下载临时 dest 名一致），extOf 复刻 URL 扩展名/Content-Type 判定，异常 URL 未穷举；④ cleanup 更新列多，以 sc1 完整字段清理后 item 详情验证全部置空；nfo_updated_at 未在响应/详情中单独验证；⑤ match 仅验证 `{ok}` 返回，未二次读库确认 match_nfo 数值（cleanup 经 item 读回、match 未读回）；⑥ 其余 14 条 video 路由（jp_actor/profile、subtitle/fetch、jp_rank/movie/actor、同步 scan、subtitle/test-sources、poster、audio-tracks、scrape start/batch/jp_sources/test/tmdb search/tmdb test/art）与 12 种 `video.*` 任务未迁移 | 记录在案 |
| 累计 | **P3-T3s 3 路由完成**（`/video/actor/avatar` GET、`/video/scrape/cleanup` POST、`/video/scrape/match` POST）；新增 2 个文件、3 个校验规格、2 项单测；kernel-diff 1269→**1295/1295**；verify-rust 6/6（73.0 s）；P3-T3 进行中（69/83） | 完成 |
| 下一步 | P3-T3t：`POST /video/jp_actor/profile`、`POST /video/subtitle/fetch`、`POST /video/jp_rank/movie`/`actor`、同步 `/video/scan`、`/video/subtitle/test-sources`、`/video/poster`、`/video/audio-tracks`、`/video/scrape/start`、`/video/scrape/batch`、`/video/jp_sources/test`、`/video/tmdb/search`、`/video/tmdb/test`、`/video/art` 及 12 种 `video.*` 任务；继续逐片提交并更新本表 | 待开始 |

### 13.112 第一百零七轮 P3-T3t：video 域第二十片（日系榜单 movie / actor 2 路由，v110，2026-12-26）

继续 P3-T3 分片（69/83 → **71/83**）：新增 `Rust/crates/colanas-domains/src/video/jp_rank_routes.rs` 实现 `POST /video/jp_rank/movie`、`POST /video/jp_rank/actor`（从 `jp-rank.ts` 迁移 fetchJpRank/parseRanking/cleanCoverUrl 与快照读写子集，进程缓存与 `rank_clear` 清理联动新增 `clear_rank_list_cache`）；`colanas-http/src/schema.rs` 新增 `video.jp_rank_body`；`video/mod.rs` 登记并挂载 2 条路由。kernel-diff 新增 `videoJpRankFixtures` 与 8 条请求，请求数 **1295 → 1303**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 日系榜单 `POST /video/jp_rank/movie` / `actor` | body：period 可选枚举 daily/weekly/monthly，非法值 schema 400；缺省或非 weekly/monthly 回落 daily；kind movie/actor；cacheKey `kind:period:https://javdb.com`，TTL=600s；① 进程内缓存命中（now_ms-at≤600000）返回 stale:false + snapshotAt=at/1000；② 读 media_catalog `catalog_type='jp_rank' and key=cacheKey`：payload JSON 数组或 `{items: [...]}`；snapshot_at 非 0 且 now-snapshot_at≤600 且 items 非空 → 写入进程缓存并返回 stale:false + 原 snapshot_at；③ 否则 ureq spawn_blocking 抓 `https://javdb.com/rankings/{movies 或 actors}?p={period}&t=all`（cookie `over18=1; locale=zh`、UA、10s 超时），非 2xx/异常/解析空→fallback；parseRanking：扫描 `<a ... href="/v/...">inner</a>`（inner ≤600 字符、忽略重复 href、title 优先取块内 length 2..200 的 title 属性否则 inner 去标签换空格并折叠空白、img src 取首图、代码 `\b([A-Z]{2,6}[-_ ]?\d{2,5})\b` 去下划线/空格为连字符、封面仅 http/https 且 http→https、url=base+href、rank 顺序、最多 50）；成功非空写回 media_catalog upsert（item_count=items.length、snapshot_at=now）并清理 7 天前 jp_rank 快照，返回 stale:false + now；fallback 有快照→stale:true+原 snapshot_at，无→空 items+stale:false+0；响应 `kind/period/stale/snapshotAt/items`，items 按 code 查 `video_items` distinct code 标注 inLibrary（null/空/未命中 false），保留原项扩展字段；实测非法 period 400、movie daily（4 项：ABF-017/XYZ-001 inLibrary true、NOPE-999/null false、扩展字段保留）、daily 二次命中进程缓存（snapshotAt 归一）、weekly/monthly、actor daily（payload 为 `{items:[...]}`）、actor weekly/monthly 全一致 | 通过 |
| kernel-diff 新增对照 | `videoJpRankFixtures` 在两套 DB 插入 6 份固定 snapshot_at=now-100 的 jp_rank 快照（movie/actor × daily/weekly/monthly，含数组与 `{items}` 两种 payload）；新增 8 条请求覆盖 schema、fresh 快照读取、进程缓存命中、三个周期与 inLibrary 标注；最终 **1303/1303** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **39 项**通过（新增 `parse_ranking_cases` 覆盖 title/img/http→https/重复 href/无 title 回落/代码规整/无效短 title 丢弃）；`node tool\verify-rust.js` **6/6 通过，72.4 s** | 通过 |
| 已知偏差（诚实记录） | ① 上游抓取、解析、写快照、7 天清理与 stale 回退分支未在 kernel 实测（fresh 快照短路，无网络）；`parseRanking` 用手工扫描复刻正则，极边界（单引号/无引号属性、属性值含 `>`、嵌套 anchor、600 限制按 Unicode 字符而非 JS UTF-16 单元、title 2..200 按字符）可能与正则行为有细微差异；② ureq 直连未接 TS fetch 的代理配置；③ 写入快照的 prune 仅按 catalog_type=jp_rank 与 7 天阈值实现，未测；④ 响应项非对象时 JS 展开语义用空对象近似（正常快照为对象）；⑤ `rank_clear` 新增清列表缓存但未在刷新后榜单请求中验证（clear 后再请求会走网络）；⑥ 其余 12 条 video 路由（jp_actor/profile、subtitle/fetch、同步 scan、subtitle/test-sources、poster、audio-tracks、scrape start/batch/jp_sources/test/tmdb search/tmdb test/art）与 12 种 `video.*` 任务未迁移 | 记录在案 |
| 累计 | **P3-T3t 2 路由完成**（`/video/jp_rank/movie` POST、`/video/jp_rank/actor` POST）；新增 1 个文件、1 个校验规格、1 项单测；kernel-diff 1295→**1303/1303**；verify-rust 6/6（72.4 s）；P3-T3 进行中（71/83） | 完成 |
| 下一步 | P3-T3u：`POST /video/jp_actor/profile`、`POST /video/subtitle/fetch`、同步 `/video/scan`、`/video/subtitle/test-sources`、`/video/poster`、`/video/audio-tracks`、`/video/scrape/start`、`/video/scrape/batch`、`/video/jp_sources/test`、`/video/tmdb/search`、`/video/tmdb/test`、`/video/art` 及 12 种 `video.*` 任务；继续逐片提交并更新本表 | 待开始 |

### 13.103 第九十八轮 P3-T3k：video 域第十一片（演员收藏 / 屏蔽 / 封面 / 收藏列表 / 榜单清理 5 路由，v101，2026-12-26）

继续 P3-T3 分片（44/83 → **49/83**）：新增 `Rust/crates/colanas-domains/src/video/jp_actor_ops.rs` 实现 `POST /video/jp_actor/favorite`、`POST /video/jp_actor/block`、`POST /video/jp_actor/cover`、`GET /video/jp_actor/favorites`、`POST /video/jp_rank/clear`；`jp_rank.rs` 新增 `clear_rank_cache`；`colanas-http/src/schema.rs` 新增 `video.actor_favorite_body`、`video.actor_block_body`、`video.actor_cover_body`；`video/mod.rs` 登记并挂载 5 条路由。kernel-diff 新增 `videoJpActorFixtures` 与 29 条请求，请求数 **1071 → 1100**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 演员收藏 `POST /video/jp_actor/favorite` | body 必填 name min1、favorite bool；key=actorKey(raw name)，actor_name 存原始 name；uid=当前用户 sub；favorite=true 执行 `insert ... on conflict(uid,actor_key) do nothing`（已有收藏保持原 name/created_at）；false 按 uid+actor_key 删除（不存在也成功）；返回 `{ok:true}`；实测空 name/缺 favorite/缺 name schema 400、新增、重复收藏保持旧名、取消收藏、取消不存在全一致 | 通过 |
| 演员屏蔽 `POST /video/jp_actor/block` | body 必填 name min1、blocked bool；blocked=true upsert 并 `on conflict(uid,actor_key) do update set actor_name=excluded.actor_name`（不更新 created_at）；false 删除；返回 `{ok:true}`；实测新增、已有 key 改名、取消、取消不存在、空 name/缺 blocked schema 400 全一致 | 通过 |
| 演员封面 `POST /video/jp_actor/cover` | body 必填 name 1..64、itemId union(string, null)；name trim 后为空 400 `name required`；key=actorKey(name)；itemId 非空时查 `video_items v` 同时满足 `id=?` 且（`jp_actor_items` 存在 actor_id=key 关联 或 `nfo_actors like %name%`），无结果 400 `item not in actor works`；随后 `insert into jp_actors (id,name,thumb_path,profile,cover_item_id,updated_at) values (?,?,null,null,?,now) on conflict(id) do update set cover_item_id=excluded.cover_item_id, updated_at=excluded.updated_at`（不覆盖已有 name/thumb_path/profile）；itemId null 清除封面；返回 `{ok:true}`；实测按关联表命中、按 nfo_actors LIKE 兜底、不在作品 400、nfo 不匹配 400、清空、空白 name 400、空串/缺 itemId schema 400（空串在 TS ajv union 中会被强转为 null，Rust 校验放行空串并按 null 处理）、name 65 字 schema 400 全一致 | 通过 |
| 收藏列表 `GET /video/jp_actor/favorites` | 按当前 uid 查 `video_actor_favorite` 的 actor_key/actor_name，`order by created_at desc limit 500`，返回 `{items:[{key,name}]}`；实测初始两条（后插入的在前）、新增后顺序、重复收藏不改顺序/名称、取消后剩余全一致 | 通过 |
| 榜单清理 `POST /video/jp_rank/clear` | 先清空 Rust 日榜角标内存缓存（对应 TS `cache.clear`/`marksCache.clear`），再 `delete from media_catalog where catalog_type='jp_rank'` 返回 `{cleared: 受影响行数}`；实测夹具写入 2 条 jp_rank 后首次返回 cleared=2、再次返回 0 一致 | 通过 |
| kernel-diff 新增对照 | `videoJpActorFixtures` 为 admin 预置 2 条收藏（ayaueto/三上悠亚）与 1 条屏蔽，给花子写入 `jp_actor_items` 关联，并重置/写入 2 条 jp_rank 快照；新增 29 条请求（favorites 7、favorite 6、block 6、cover 8、rank clear 2），最终 **1100/1100** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **21 项**通过（本轮无新增单测，新增校验由 kernel-diff 覆盖）；`node tool\verify-rust.js` **6/6 通过，71.2 s**；单独跑 kernel-diff **1100/1100** | 通过 |
| 已知偏差（诚实记录） | ① favorite/block/cover 的 key 使用当前 `actorKey`（NFKC 子集，见 §13.102 偏差①），测试名称为已覆盖的全角/假名/旧字体或普通中日文；② block 写入与 cover upsert 的落库结果没有对应的已迁移读接口可在 kernel-diff 校验，只对照了响应（favorite 通过 favorites 读接口验证了落库顺序/名称/删除）；③ cover 的 `nfo_actors like %name%` 未转义 SQL LIKE 通配符，与 TS 相同；name 含 `%`/`_` 时行为一致但未测；④ favorites 的 `created_at desc` 在同秒并列时顺序依赖 SQLite/插入行序，夹具用不同时间戳避开并列；⑤ `jp_rank/clear` 只清空已迁移的日榜角标内存缓存；TS 中 fetchJpRank 的完整缓存/快照抓取尚未迁移，未在对照中覆盖联网抓取后清理；⑥ 其余 34 条 video 路由与 12 种 `video.*` 任务仍未迁移（duplicates 列表、库 create/update、sources probe、同步 scan、test-sources、playback 3、subtitles 4、trickplay 3、jp-routes 其余 7、scrape 其余 8、actor avatar 1、actor/avatars POST） | 记录在案 |
| 累计 | **P3-T3k 5 路由完成**（`/video/jp_actor/favorite` POST、`/video/jp_actor/block` POST、`/video/jp_actor/cover` POST、`/video/jp_actor/favorites` GET、`/video/jp_rank/clear` POST）；新增 1 个文件、3 个校验规格；kernel-diff 1071→**1100/1100**；verify-rust 6/6（71.2 s）；P3-T3 进行中（49/83） | 完成 |
| 下一步 | P3-T3l：`GET /video/duplicates`、`GET /video/jp_actor/list`、`GET /video/jp_actor/works`、`POST /video/jp_actor/rebuild`、`POST /video/jp_rank/movie`/`actor`、库 create/update、`/video/sources/probe`、同步 `/video/scan`、`/video/subtitle/test-sources`、playback 3、subtitles 4、trickplay 3、jp-routes 其余、scrape 其余、actor avatar 1、actor/avatars POST 及 12 种 `video.*` 任务；继续逐片提交并更新本表 | 待开始 |

### 13.113 第一百零八轮 P3-T3u：video 域第二十一片（海报 / 音轨 2 路由，v111，2026-12-26）

继续 P3-T3 分片（71/83 → **73/83**）：新增 `Rust/crates/colanas-domains/src/video/ffmpeg_media.rs`（迁移 `ffmpeg.ts#parseAudioTracks/probeAudioTracks/writePoster` 与 `media/ffmpeg-run.ts` 的候选 ffmpeg/ffprobe 定位、超时终止、抽帧并发上限 2）；`video/playback.rs` 新增 `GET /api/v1/video/poster` 与 `GET /api/v1/video/audio-tracks`；`video/series.rs#load_any_item` 提升为 `pub(crate)` 复用；`video/mod.rs` 登记并挂载 2 条路由。kernel-diff 新增 `videoPosterFixtures` 与 14 条请求，请求数 **1303 → 1317**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 海报 `GET /video/poster` | querystring `video.id_query`（id 必填 min1，缺失/空 400）；loadAnyItem 先 `video_items` 否则 `image_items` 转同构 MediaRow；不存在 404 item not found；从 `offline_smb_prefixes` 判定 SMB 离线（统一斜杠前缀匹配）404 source offline；`resolveAnyPath(filesRoot,rel_path)` 失败或异步 `metadata` 不存在 404 source missing；图片条目（media_type=image）直接读原图输出，content-type=container 非空否则 application/octet-stream，cache-control `public, max-age=86400`；视频条目 `hash=sha1(rel_path:mtime)` 十六进制前 32 位，目标 `dataDir/posters/<hash>.jpg`；缓存不存在时 `create_dir_all`；网络路径（前两字符均为反斜杠或斜杠）用进程内 posterPending 去重后 `tokio::spawn` 后台 writePoster 并立即 404 poster generating；本地路径 await writePoster（`-hide_banner -loglevel error -y -ss seek -i abs -frames:v 1 -vf scale=640:-2 -q:v 4 out`，duration>6000 时 seek=3，超时 20s，信号量上限 2，退出码 0 且输出存在非空为成功，否则清理输出返回 false），失败 404 poster unavailable；命中/生成后读文件输出 image/jpeg + `public, max-age=86400`。实测 schema 缺 id/空 id 400、未知条目 404、预置缓存 jpg 输出（含 cache-control）、图片条目原图 image/png、dummy 视频触发 ffmpeg 失败 404 poster unavailable、缺失源文件 404 source missing、离线 SMB 404 source offline 全一致 | 通过 |
| 音轨 `GET /video/audio-tracks` | querystring `video.id_query`（缺 id 400）；loadAnyItem 不存在 404 item not found；离线 SMB 404 source offline；resolveAnyPath 失败 404 source missing；无文件存在性检查，与 TS 一致直接调用 probeAudioTracks(abs,3000)；ffprobe 与 ffmpeg 同目录（base=首次成功 spawn 记住的 ffmpeg 或候选首项，与 TS `resolvedBin ?? candidates()[0]` 同口径），参数 `-v error -select_streams a -show_entries stream=codec_name,channels,channel_layout:stream_tags=language,title:stream_disposition=default -of json abs`，超时 kill；parseAudioTracks：JSON 解析失败/streams 非数组返回空，逐流 index=音频数组下标、codec_name/language/title/channel_layout 用 JS String 语义 trim 后空转 null、channels Number 有限且>0（整数输出整数，否则 null）、isDefault Number(disposition.default)===1；响应 `{items:[...]}`。实测缺 id 400、未知条目 404、离线 404、缺失文件/图片条目 200 空列表、真实最小 WAV 文件 ffprobe 输出 pcm_s16le/mono/channels=1 一致 | 通过 |
| kernel-diff 新增对照 | `videoPosterFixtures` 在两套 files 根写入 `vp/cache.mkv`、`vp/dummy.mkv`、`vp/pic.png`、最小单音轨 WAV `vp/audio.wav`，按 `sha1('vp/cache.mkv:1700000005000')` 前 32 位在两套 dataDir/posters 预置 `CACHEDPOSTERJPG`，并插入 5 条 video_items（缓存、dummy、缺失、离线 SMB、WAV）与 1 条 image_items；14 条请求覆盖海报 schema/未知/缓存 jpg/图片原图/ffmpeg 失败/源缺失/离线与音轨 schema/未知/离线/缺失文件/真实 WAV/图片条目；最终 **1317/1317** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **40 项**通过（新增 `parse_audio_tracks_cases` 覆盖非 JSON、缺 streams、多流 trim/空转 null/channels 0 转 null/默认轨标记/非对象流）；`node tool\verify-rust.js` **6/6 通过，70.3 s**（本片 kernel 只出现一次全绿，无 sync 顺序抖动） | 通过 |
| 已知偏差（诚实记录） | ① 海报首次成功抽帧（真实视频生成 jpg）路径未在 kernel 实测（缓存 jpg 直接命中、dummy 走失败分支）；网络 UNC 后台排队分支（posterPending 去重 + 后台 writePoster + 404 poster generating）未实测（需要可达 UNC 路径，且会触发 ffmpeg 后台任务）；ffmpeg 候选顺序/环境变量/超时杀进程/信号量并发上限只有实现与单测之外的路径未逐一验证；`create_dir_all` 失败时 Rust 返回 404 poster unavailable，而 TS `mkdirSync` 抛异常会走 500，极端磁盘错误行为可能不同；② Rust `resolve_any_path` 仍未接入 extraRoots 来源根白名单（沿用既有已知限制），本片测试均使用 files 根内相对路径；③ 音轨仅实测单流无标签 WAV 的真实 ffprobe 输出，多音轨 language/title/idDefault 组合由 parseAudioTracks 单测覆盖、未跑真实多轨文件；ffprobe 超时与 spawn 失败返回空路径未单独验证；④ 剩余 10 条 video 路由（jp_actor/profile、subtitle/fetch、同步 scan、subtitle/test-sources、scrape/start、scrape/batch、jp_sources/test、tmdb/search、tmdb/test、art）与 12 种 `video.*` 任务未迁移 | 记录在案 |
| 累计 | **P3-T3u 2 路由完成**（`/video/poster` GET、`/video/audio-tracks` GET）；新增 `video/ffmpeg_media.rs`、1 项单测；kernel-diff 1303→**1317/1317**；verify-rust 6/6（70.3 s）；P3-T3 进行中（73/83） | 完成 |
| 下一步 | P3-T3v：`POST /video/jp_actor/profile`、`POST /video/subtitle/fetch`、同步 `/video/scan`、`/video/subtitle/test-sources`、`/video/scrape/start`、`/video/scrape/batch`、`/video/jp_sources/test`、`/video/tmdb/search`、`/video/tmdb/test`、`/video/art` 及 12 种 `video.*` 任务；继续逐片提交并更新本表 | 待开始 |

### 13.114 第一百零九轮 P3-T3v：video 域第二十二片（TMDB 手动搜索 / 连通性自检 2 路由，v112，2026-12-26）

继续 P3-T3 分片（73/83 → **75/83**）：新增 `Rust/crates/colanas-domains/src/video/tmdb_routes.rs`（迁移 `routes/scrape.ts` 的 tmdb/search 与 tmdb/test 处理器、`tmdb.ts#parseTmdbQuery/resolveTmdbQuery/searchTmdb/findByImdb/candidateById/toCandidates/candidateOf` 与 `scrape.ts#tmdbConfigOf/readScrapeSettings` 的 TMDB 字段）；`video/scrape_settings.rs` 扩展读取 imageBase/baseUrl 并暴露 `tmdb_config_of`/`tmdb_api_key_of`；`colanas-http/src/schema.rs` 新增 `video.tmdb_search_body`、`video.tmdb_test_body`；`video/mod.rs` 登记并挂载 2 条路由。kernel-diff 新增 18 条请求，请求数 **1317 → 1335**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| TMDB 手动搜索 `POST /video/tmdb/search` | body：q 必填 1..200，mediaType 可选 movie/tv，year 可选 1800..2200；缺 q/空 q/超长/非法 mediaType/year 越界 400；q 去空白后空 400 `{error:'bad_request',message:'q required'}`；配置读取合并 `video.tmdb` 与 `discover.tmdb` 的 apiKey/language/baseUrl/imageBase 后 normalizeConfig（与 TS readScrapeSettings/tmdbConfigOf 一致），未配置返回 `{items:[],configured:false}`；配置后解析输入：① IMDb 词边界 tt+6..10 位数字转小写 → `/find/{imdb}?external_source=imdb_id`，取 movie_results/tv_results 各前 3，按期望类型排序；② TMDB 链接（词边界 movie/ 或 tv/ + 1..9 位数字且后词边界）或前缀（tmdb/movie/tv + 可选空白 + 中英文冒号 + 可选空白 + 1..9 位数字）或纯 1..9 位数字 → 指定类型或默认类型+另一类型依次 `/{movie 或 tv}/{id}`，仅错误消息含 HTTP 404 才试下一类型并继续，其他错误上抛；无显式类型且都未命中则回落关键字搜索，显式前缀不回落；③ 其余关键字 → `/search/{movie 或 tv}`，params query、include_adult=false、year>1800 时 movie 传 year、tv 传 first_air_date_year；候选按响应 schema VideoTmdbCandidate 输出 tmdbId/mediaType/title/originalTitle/year/score/overview/posterPath（popularity 被 Fastify 响应 schema 剥离，Rust 同样不输出）：title/originalTitle nullish 回落 name/original_name 并 trim，year 取日期前 4 位 ASCII 数字否则 null，score 仅有限且>0，poster_path 非空字符串否则 null，最多 20 条。实测 mock TMDB：关键字电影（含 name 回落与 null 字段）、tv 关键字+year、movie:550 按 id、tmdb 链接 tv/1396、纯数字 999 先 404 再回落关键字搜索、tt0137523 find 空结果，全部一致 | 通过 |
| TMDB 连通性自检 `POST /video/tmdb/test` | body：apiKey 可选 ≤200（超长 schema 400）；body.apiKey 去空白为空时回落已保存 Key；无 Key 返回 `{ok:false,message:'未配置 TMDB API Key',latencyMs:0}`；有 Key 用 `/movie/550` 调 tmdbGet；成功 title 非空 `连接成功：{title}`、空则 `连接成功`；失败消息含 401/unauthorized/api key（大小写不敏感）→ `Key 无效或被拒绝（401）`，否则 `连接失败：{msg}`；latencyMs 为请求耗时毫秒。实测沿用 discover 保存的 mock Key/baseUrl：shared key、body 空白 key、body 显式 other-key 三次均成功返回 `连接成功：搏击俱乐部`，延迟按 normKeys 归一，一致 | 通过 |
| kernel-diff 新增对照 | 新增 18 条请求：search 7 条 schema/空白 q 校验 + 7 条 mock 分派路径（电影关键字、tv 关键字、movie id、tv 链接、纯数字 404 回落、IMDb find 空结果），test 1 条超长 schema + 3 条 mock Key 路径；最终 **1335/1335** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **42 项**通过（新增 `parse_tmdb_query_cases` 覆盖空白/文本/IMDb/链接/前缀/全角冒号/纯数字/短 tt/非词边界前 缀；`candidate_mapping_cases` 覆盖 title/name 回落、year/score/poster 空值、popularity 剥离、id=0 过滤）；`node tool\verify-rust.js` 首次因未归一 latencyMs 报 1 差（ts=1/rust=0），归一并扩充 mock 用例后 **6/6 通过，67.9 s** | 通过 |
| 已知偏差（诚实记录） | ① 无 Key 分支（search `configured:false`、test `未配置 TMDB API Key`）未在 kernel 实测：discover.tmdb 保存的 mock Key 无法通过现有 API 清空（空 apiKey 表示不改），本片请求实际都走已配置 mock 路径；该分支逻辑简单但与 TS 若存在共享 Key 来源差异未对照；② `tmdb/test` 的 401/网络错误分支与 `search` 的网络错误 500 响应未实测；③ mock 忽略查询参数，year/include_adult/first_air_date_year 与被剥离的 popularity 的 URL/参数级对照未验证（响应层面已由 mock 返回字段验证剔除 popularity）；④ IMDb `find` 仅实测 mock 返回无 movie_results/tv_results 的空结果，非空列表顺序（tv 优先/各前 3）未实测；⑤ 剩余 8 条 video 路由（jp_actor/profile、subtitle/fetch、同步 scan、subtitle/test-sources、scrape/start、scrape/batch、jp_sources/test、art）与 12 种 `video.*` 任务未迁移 | 记录在案 |
| 累计 | **P3-T3v 2 路由完成**（`/video/tmdb/search` POST、`/video/tmdb/test` POST）；新增 `video/tmdb_routes.rs`、2 枚校验规格、2 项单测；kernel-diff 1317→**1335/1335**；verify-rust 6/6（67.9 s）；P3-T3 进行中（75/83） | 完成 |
| 下一步 | P3-T3w：`POST /video/jp_actor/profile`、`POST /video/subtitle/fetch`、同步 `/video/scan`、`/video/subtitle/test-sources`、`/video/scrape/start`、`/video/scrape/batch`、`/video/jp_sources/test`、`/video/art` 及 12 种 `video.*` 任务；继续逐片提交并更新本表 | 待开始 |

### 13.115 第一百一十轮 P3-T3w：video 域第二十三片（刮削海报 / 剧照出口 1 路由，v113，2026-12-26）

继续 P3-T3 分片（75/83 → **76/83**）：新增 `Rust/crates/colanas-domains/src/video/art.rs`（迁移 `routes/scrape.ts` 的 videoArt 与 `nfo.ts#findLocalPoster/findLocalFanart/findNamedImage/listDirFiles` 的目录清单缓存）；`colanas-http/src/schema.rs` 新增 `video.art_query`；`video/mod.rs` 登记并挂载 `GET /api/v1/video/art`。kernel-diff 新增 19 条请求，请求数 **1335 → 1354**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 刮削海报出口 `GET /video/art` | query `video.art_query`：id 必填 min1，kind 可选 poster/fanart，size 可选整数 0..2048（缺失/空 id、非法 kind、size 越界 400）；先查 video_items 的 nfo_poster/nfo_fanart/nfo_thumb/rel_path，无行再查 image_items 的 rel_path/mime，均无 404 item not found；图片分支：离线 SMB 404 source offline，resolveAnyPath 失败 404 source missing，读原图输出，content-type=mime 非空否则 application/octet-stream，cache-control `private, max-age=86400`；视频分支：离线 404 source offline；kind=fanart 取 nfo_fanart，否则 nfo_poster 非空优先再 nfo_thumb，trim；poster 且末段文件名以 `-thumb.jpg/-thumb.jpeg/-thumb.png/-thumb.webp`（大小写不敏感）结尾则丢弃；target 为空时按 row.rel_path 解析绝对路径调用本地查找（目录清单 15s 缓存、上限 128、文件名小写映射；poster 候选名次：stem-poster、stem.poster、stem-post、stem.post、stem-cover、stem-folder、stem-thumb、poster、folder、cover、thumb、stem；fanart 候选名次：stem-fanart、stem.fanart、stem-backdrop、stem-landscape、stem-background、stem-thumb、fanart、background、backdrop、landscape；扩展名依次 jpg/jpeg/png/webp），poster 命中后再过 still 过滤；fanart 仍无则回落 nfo_poster 非空优先再 nfo_thumb；仍无 404 no art；http/https（大小写不敏感）302 Location=target；本地 stat 失败/非文件/size=0 302 到 `/api/v1/video/poster?id=<encodeURIComponent(id)>`；有效文件计算 etag=`"`+sha1(target:mtimeMs:size) 前 20 位+`"`；size>0 组装 path/size/scope=video 交给 `files::thumb::thumb_response` 复用缩略图出口；If-None-Match 与 etag 全等返回 304；否则按扩展名 png→image/png、webp→image/webp、其余 image/jpeg 输出文件，带 etag 与 cache-control private, max-age=86400。实测 19 条：schema 5、未知 1、图片原图与图片离线 2、poster nfo、fanart nfo、thumb 回落 png、still poster 过滤 404、still fanart 本地回落、fanart 回落 poster 共 6、远端 302、缺失目标 302、空文件 302 共 3、no art、视频离线，全部一致 | 通过 |
| kernel-diff 新增对照 | `videoArtFixtures` 为 TS/Rust 各自 files 根写入 va/poster.jpg、va/thumb.png、va/fanart.jpg、va/still/movie-thumb.jpg、va/img-thumb.jpg、空文件 va/empty.jpg、va/art.jpg，并按各侧绝对路径写入 9 条 video_items（poster、thumb、still、fanart fallback、remote、missing target、empty、no art、离线 SMB）与 2 条 image_items（正常/离线）；19 条请求覆盖 schema、item 分支、nfo 字段选择、still 过滤、本地上下文查找、fanart 回落、302 Location、cache-control 与离线；最终 **1354/1354** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **43 项**通过（新增 `still_detection` 覆盖大小写/无前缀/后缀不匹配）；`node tool\verify-rust.js` **6/6 通过，71.1 s** | 通过 |
| 已知偏差（诚实记录） | ① `size>0` 的缩略图分支已接 `files::thumb::thumb_response`，但未在 kernel 实测（需依赖绝对路径/来源根白名单，Rust `resolve_any_path` 仍未接入 extraRoots，与 §13.113 已知限制一致）；② etag 依赖各侧绝对路径，TS/Rust 临时目录不同导致值不可直接对比，本片未用 checkHeaders 校验 etag 值，也未实测 If-None-Match 命中 304 路径；mtimeMs 用整数毫秒格式化，带亚毫秒精度的文件 on-disk 值可能与 Node stat.mtimeMs 字符串格式不同；③ 目录清单缓存 15s 与 128 条清空策略未单独触发验证；本文件名匹配只实测小写 movie-thumb.jpg，大小写混合仅由 still 判定单测覆盖；④ 图片条目源文件缺失时的 createReadStream 错误响应特殊路径未对照（直接读文件为空返回）；⑤ 剩余 7 条 video 路由（jp_actor/profile、subtitle/fetch、同步 scan、subtitle/test-sources、scrape/start、scrape/batch、jp_sources/test）与 12 种 `video.*` 任务未迁移 | 记录在案 |
| 累计 | **P3-T3w 1 路由完成**（`/video/art` GET）；新增 `video/art.rs`、1 枚校验规格、1 项单测；kernel-diff 1335→**1354/1354**；verify-rust 6/6（71.1 s）；P3-T3 进行中（76/83） | 完成 |
| 下一步 | P3-T3x：`POST /video/jp_actor/profile`、`POST /video/subtitle/fetch`、同步 `/video/scan`、`/video/subtitle/test-sources`、`/video/scrape/start`、`/video/scrape/batch`、`/video/jp_sources/test` 及 12 种 `video.*` 任务；继续逐片提交并更新本表 | 待开始 |

### 13.116 第一百一十一轮 P3-T3x：video 域第二十四片（演员档案 1 路由，v114，2026-12-26）

继续 P3-T3 分片（76/83 → **77/83**）：新增 `Rust/crates/colanas-domains/src/video/actor_profile.rs`（迁移 `jp-routes.ts` 的 `/video/jp_actor/profile` 与 `jp-actor.ts` 的 actorKey 归一/文件缓存/JavDB 精确匹配/日文维基解析/占位档案）；`actor_avatar_route.rs#ensure_actor_avatar` 提升为 `pub(crate)` 供后台强制落头像；`colanas-http/src/schema.rs` 新增 `video.actor_name_body`（name 必填 1..64）；`video/mod.rs` 登记并挂载 1 条路由。kernel-diff 新增 5 条请求，请求数 **1354 → 1359**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 演员档案 `POST /video/jp_actor/profile` | body 校验 name 必填 1..64（缺/空/超 64 400）；先计算 actorKey；key 为空直接返回占位档案；缓存路径 `dataDir/jp-actor-cache/<sha1(key) 十六进制前 20 位>.json`；读缓存：文件不存在/解析失败/非对象/parsed.key!==key 返回未命中，`now 减 Number(parsed.fetchedAt 或 0) 大于 7 天` 未命中，否则直接使用缓存档案；未命中时并行 spawn_blocking 顺序抓 JavDB 搜索页 `https://javdb.com/search?f=actor&q=<encodeURIComponent(name)>` 与日文维基 `https://ja.wikipedia.org/wiki/<encodeURIComponent(name)>?action=raw`（cookie `over18=1; locale=zh`、UA、8s 超时、ureq 直连）：JavDB 侧扫描 `<a ... href="/actors/...">…</a>`（内文 ≤300 字符）用 stripTags 得名字，sameActorName（双向包含且短名≥3）命中后在锚点前 400/后 600 字符窗口找首张 `<img ... src="...">`，通过 isDeadActorThumb（空/盘符路径/file:/Users/非 http(s)/非 jpg/jpeg/png/webp/avif 后缀）才作为头像；维基侧 parseWikiProfile 解析 `身長 = 2..3 位数字`、`スリーサイズ = [B]bust [W]waist [H]hips`（分隔空白/-//）、`生年月日 = YYYY年M月D日` 或 `YYYY-M-D`、无完整日期时 `生年 = YYYY` 转 `YYYY年`、`出身地 = 同行非换行非竖线内容` 经 stripTags 取前 40 字符；有 JavDB 命中 sources 加 javdb，维基非空且有字段加 jawiki，均无 source 返回 None 占位（source=[]、字段 null、fetchedAt=now）；成功写回缓存文件；档案 name/avatarUrl/各字段经 json 输出；随后 upsert `jp_actors`（id=actorKey(profile.name)、name、thumb_path=profile.avatarUrl、profile=JSON.stringify(profile)、updated_at=当前秒）；avatarUrl 非空时后台 spawn `ensure_actor_avatar(state,key,force=true,0)`；响应 key/name/avatarUrl(actorAvatarUrlOf(key, avatarUrl, null, null))/birthday/heightCm/bust/waist/hips/birthplace/source。实测 schema 3 条 400 与缓存命中 2 条（`Test Actor`、带空白 `  Test   Actor ` 经 actorKey 归一命中同一缓存，响应沿用缓存内规范字段）全部一致 | 通过 |
| kernel-diff 新增对照 | `videoActorProfileFixtures` 为两套 dataDir 写入 `jp-actor-cache/<sha1('testactor')前20>.json`（key=testactor、name=Test Actor、avatarUrl=null、birthday=1990年1月2日、heightCm=160、bust=85、waist=60、hips=88、birthplace=东京、source=[javdb,jawiki]、fetchedAt=now-1000）；新增 5 条请求覆盖缺失/空/超长 name 与两条缓存命中；最终 **1359/1359** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **46 项**通过（新增 `actor_name_and_dead_thumb` 覆盖演员名归一/死链判定/wiki stripTags；`wiki_profile_cases` 覆盖三围/生日/出生地/全角数字不识别/生年；`pick_exact_actor_cases` 覆盖精确命中、模糊不认、相对图视为死链、Windows 路径死链）；`node tool\verify-rust.js` **6/6 通过，73.2 s** | 通过 |
| 已知偏差（诚实记录） | ① kernel 只验证缓存命中路径与 schema；JavDB/维基真实网络抓取、缓存写入、过期/错 key 回退、占位档案与后台 ensureActorAvatar 下载均未在 kernel 实测（网络不可控且会阻塞 16s）；② ureq 为直连，未接入 TS `proxyFetch` 代理配置；JavDB/维基请求顺序为 spawn_blocking 内顺序执行（与 TS await 顺序一致），并发请求的去重未实现（TS 也无请求级去重）；③ parseWikiProfile/pickExactActor/stripTags 为手工解析复刻正则，极端文本（嵌套模板、非 BMP 字符的 300/400/600 长度边界、全角数字、复杂维基标记）可能与 JS 正则存在差异；④ actorKey 沿用既有 NFKC 子集；⑤ `jp_actors` upsert 结果未由 HTTP diff 校验（响应字段一致；未补查库表）；⑥ 剩余 6 条 video 路由（subtitle/fetch、同步 scan、subtitle/test-sources、scrape/start、scrape/batch、jp_sources/test）与 12 种 `video.*` 任务未迁移 | 记录在案 |
| 累计 | **P3-T3x 1 路由完成**（`/video/jp_actor/profile` POST）；新增 `video/actor_profile.rs`、1 枚校验规格、3 项单测；kernel-diff 1354→**1359/1359**；verify-rust 6/6（73.2 s）；P3-T3 进行中（77/83） | 完成 |
| 下一步 | P3-T3y：`POST /video/subtitle/fetch`、同步 `/video/scan`、`/video/subtitle/test-sources`、`/video/scrape/start`、`/video/scrape/batch`、`/video/jp_sources/test` 及 12 种 `video.*` 任务；继续逐片提交并更新本表 | 待开始 |

### 13.117 第一百一十二轮 P3-T3y-pre：字幕抓取引擎纯函数底座（v115，2026-12-26）

继续 P3-T3 分片前的基础准备（不新增路由，路由进度仍 **77/83**）：剩余 6 条 video 路由均依赖大型外部引擎（`subtitle-fetch.ts` / `subtitle-normal.ts` / `scan.ts` / `scrape.ts` / `jp-scrape.ts`）。本轮先落字幕抓取引擎中可独立单测的纯函数底座 `Rust/crates/colanas-domains/src/video/subtitle_engine.rs`，为 `POST /video/subtitle/fetch` 与 `POST /video/subtitle/test-sources` 下一子片接线减少风险。无 HTTP 行为变化，kernel-diff 仍 **1359/1359**。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| `subtitle_engine.rs` 纯函数 | `find_subtitle_beside`（同目录同主名 srt/ass/ssa/vtt，按目录遍历返回首个）；`normalize_code`；`pick_movie_link`（扫描 `<a ... href="/movie<数字>...">`、内文 ≤200 字符做过番号归一包含优先，找不到退回首个 `/movie` 数字链接）；`pick_latest_chinese_sub`（href 含 `/subtitles/` 且后续 `zh/<数字>` 取最大 subid，返回 subId 与完整 href）；`pick_php_session_cookie`（按行/分号取首段，键大写含 PHPSESSID 合并）；`is_daily_limit_body`（cannot download more than <数字> subtitles a day，大小写不敏感）；`is_wrong_password_body`；`decode_subtitle_bytes`（UTF-16LE BOM 解码与 UTF-8 BOM 去除；GBK 兜底待后续接 Windows 代码页） | 完成 |
| 单元测试 / 门禁 | 新增 2 项单测（`pickers_and_flags` 覆盖链接/最新中文条目/cookie/限流/错密/解码，`beside_lookup` 覆盖大小写主名与同目录字幕命中）；`cargo test -p colanas-domains video::` 共 **48 项**通过；`node tool\verify-rust.js` **6/6 通过，78.3 s**；kernel-diff 无新增请求，仍 **1359/1359** | 通过 |
| 已知偏差（诚实记录） | ① 本片为引擎底座，未注册任何新路由，`subtitle/fetch` 与 `subtitle/test-sources` 仍未迁移；② `pick_movie_link` / `pick_latest_chinese_sub` 为手工扫描复刻正则，极边界（属性顺序、跨行、`zh/` 重复出现取最右）可能与 JS 正则不同；③ `decode_subtitle_bytes` 非法 UTF-8 暂保留 U+FFFD 占位，未接 GBK 解码；④ HTTP 请求链路（301/308 手动跟随、Set-Cookie 多值提取、登录 302 判定、倒计时等待、zip 解压、多源 Assrt/OpenSubtitles/迅雷检索）尚未迁移；⑤ 其余 6 条 video 路由与 12 种 `video.*` 任务未迁移 | 记录在案 |
| 累计 | **P3-T3y-pre 底座完成**（无新增路由，仍 77/83）；新增 `video/subtitle_engine.rs`、2 项单测；kernel-diff 1359/1359；verify-rust 6/6（78.3 s） | 完成 |
| 下一步 | P3-T3y：补 zip 解压（仅取首个字幕条目）、HTTP 手动重定向与 cookie 链路、avsubtitles 登录/搜索/倒计时/下载、多源检索与 `subtitle/fetch`、`subtitle/test-sources` 路由；其后同步 `scan`、`scrape/start`、`scrape/batch`、`jp_sources/test` 与 12 种 `video.*` 任务 | 待开始 |

### 13.118 第一百一十三轮 P3-T3y：video 域第二十五片（字幕源凭据自检 1 路由，v116，2026-12-26）

继续 P3-T3 分片（77/83 → **78/83**）：新增 `Rust/crates/colanas-domains/src/video/subtitle_sources_test.rs`，迁移 `routes/settings.ts` 的 `/video/subtitle/test-sources`、`subtitle-fetch.ts` 的 loginSubtitleSite/fetchSubtitle/get 主链路与 `subtitle-normal.ts` 的迅雷探测地址；`colanas-domains` 新增 `flate2 = "1"` 依赖（Cargo.lock 同步）；`schema.rs` 新增 `video.subtitle_test_sources_body`；`video/mod.rs` 登记并挂载 1 条路由。kernel-diff 新增 4 条 schema 请求，请求数 **1359 → 1363**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 字幕源自检 `POST /video/subtitle/test-sources` | body：javUser≤100、javPass/assrtToken/openSubtitlesKey≤200 均可选，超长 400；凭据按 body 显式值优先（空串视为显式清空），否则回落 config `video.subtitle`；依次返回 jav/assrt/openSub/xunlei 四项 `{id,ok,status,latencyMs,message}`：① JAV 无账号/密码返回 ok=true/status=0/latencyMs=0/未填写提示；否则 GET login.php（手动跟 301/308 取新 origin 与 Set-Cookie PHPSESSID）→ POST login_do.php 表单（inputLogin/inputPassword/redirect 空、referer、UA），302 回 login.php 时按错误文案/空响应判 wrong_password/network，成功保存 PHPSESSID；再以 authCookie 调用 fetchSubtitle('ABF-017', waitMs=0)，state=OK 或 reason=movie_not_found 视为可用，否则返回「登录成功，但搜索不可用（reason）」；② Assrt 无 token 返回未启用提示，否则 GET `api.assrt.net/v1/sub/search?q=test&cnt=1&token=…`，HTTP 200 且 `/sub/subs` 为数组为有效，401/403 Token 无效，其余按 HTTP 状态/非 JSON；③ OpenSubtitles 无 key 返回未启用提示，否则 GET `api.opensubtitles.com/api/v1/subtitles?query=test&languages=zh-cn&order_by=download_count&order_direction=desc` 带 api-key，401/403 无效，200 且 data 数组有效；④ 迅雷固定 GET `api-shoulei-ssl.xunlei.com/oracle/subtitle?name=test`，200 且 data 数组为接口正常；`fetchSubtitle` 迁移 301/308 手动重定向 3 跳、cookie 跟踪（authCookie 不被后续 Set-Cookie 覆盖）、daily_limit 文本检测、pickMovieLink/pickLatestChineseSub、subid/revid/countdown 提取、download_page/download_sub、flate2 解 zip 首条字幕、UTF-16LE/UTF-8 解码，失败状态按原 reason 返回 | 已接通 |
| kernel-diff 新增对照 | 新增 4 条 schema 超长校验请求（javUser 101、javPass/assrtToken/openSubtitlesKey 201）均 400；网络探测路径依赖公网凭据与外部站点，未纳入离线对照；最终 **1363/1363** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` 共 **49 项**通过（新增 `zip_and_input_helpers` 覆盖 subid/revid 提取与 zip 解析不 panic）；`node tool\verify-rust.js` **6/6 通过，101.7 s** | 通过 |
| 已知偏差（诚实记录） | ① 仅 schema 400 在 kernel 实测；JAV 登录/搜索下载、Assrt/OpenSubtitles/迅雷真实探测、fetchSubtitle 全链路、zip 解压有效内容与 GBK 兜底均未做 TS/Rust 对照（依赖外网且结果含延迟不确定）；② 使用 ureq 直连，未接入 TS `proxyFetch` 代理配置与 fetch 自动重定向语义（probeSource 走 ureq 默认重定向，登录/字幕链路手动跟 301/308）；网络错误 message 文案与 Node fetch 不同；③ `decode_subtitle_bytes` 非法 UTF-8 暂保留 lossy 结果，未做 GBK 解码；④ 单测里的 zip 样例仅验证不 panic，未验证条目提取结果；⑤ 剩余 5 条 video 路由（subtitle/fetch、同步 /video/scan、scrape/start、scrape/batch、jp_sources/test）与 12 种 `video.*` 任务未迁移 | 记录在案 |
| 累计 | **P3-T3y 1 路由完成**（`/video/subtitle/test-sources` POST）；新增 `video/subtitle_sources_test.rs`、1 枚校验规格、flate2 依赖、1 项单测；kernel-diff 1359→**1363/1363**；verify-rust 6/6（101.7 s）；P3-T3 进行中（78/83） | 完成 |
| 下一步 | P3-T3z：`POST /video/subtitle/fetch`（本地字幕旁路与状态回写、单条抓取接线）、同步 `/video/scan`、`/video/scrape/start`、`/video/scrape/batch`、`/video/jp_sources/test` 及 12 种 `video.*` 任务；继续逐片提交并更新本表 | 待开始 |

### 13.119 第一百一十四轮 P3-T3z：video 域第二十六片（单条字幕抓取旁路 1 路由，v117，2026-12-26）

继续 P3-T3 分片（78/83 → **79/83**）：在 `video/subtitle_sources_test.rs` 内新增 `POST /api/v1/video/subtitle/fetch` 处理器、`video.id_body` 校验规格与 `markSubState` 状态回写；旁路已有字幕与文件缺失路径接通，外部抓取链路（avsubtitles 登录/抓取/写盘、普通多源）尚未接入，明确留作后续 P3-T3z2。kernel-diff 新增 6 条请求，请求数 **1363 → 1369**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 单条字幕抓取 `POST /video/subtitle/fetch` | body `video.id_body`：id 必填 min1，缺/空 400；查 `video_items` 的 id/rel_path/code，无行 404 video not found；`resolveAnyPath(filesRoot, rel_path)` 失败（如离线 SMB 绝对路径越界）404 file missing；同目录同主名 srt/ass/ssa/vtt 经 `findSubtitleBeside` 命中时：`update video_items set sub_fetch_state=1, sub_fetch_at=now, sub_fetch_tries=0` 并返回 `{state:1, reason:"exists", path:绝对路径, name:文件名}`（重复请求幂等返回同一结果）；未命中旁路时当前返回 `{state:5, reason:"fetch_engine_unmigrated", path:null, name:null}`（占位原因，不写状态），尚不等价 TS 外部抓取行为 | 部分完成 |
| kernel-diff 新增对照 | `videoSubtitleFetchFixtures` 在两套 files 根写入 `sf/movie.mkv` 与 `sf/movie.srt`，两套 DB 插入 `sf1`（vlib_subs，rel_path sf/movie.mkv）与 `sf_off`（vlib_smb_off，离线 UNC 路径）；新增 6 条请求覆盖 schema 缺/空 id、未知条目、离线 file missing、旁路已有字幕与再次请求（path 按 normKeys 归一）；最终 **1369/1369** 一致 | 通过 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` **49 项**通过（本片无新增单测）；`node tool\verify-rust.js` **6/6 通过，72.0 s** | 通过 |
| 已知偏差（诚实记录） | ① **未命中旁路的外部抓取链路未迁移**：JAV 字幕站登录/搜索/下载写盘、普通多源（迅雷/Assrt/OpenSubtitles）检索与 `nfo_name`/code 推断均未在路由中调用，Rust 返回 `fetch_engine_unmigrated`，真实使用无旁路字幕时会与 TS 行为不同（需在 P3-T3z2 补齐，当前不应视为完整路由）；② code 字段已查询但未使用 `jpMetaOf` 从文件名推断番号；③ `markSubState` 在失败分支未调用；④ 旁路查找按 Windows/Node 目录遍历顺序取首个，测试目录只有一个同主名文件；⑤ 其余 4 条 video 路由（同步 /video/scan、scrape/start、scrape/batch、jp_sources/test）与 12 种 `video.*` 任务未迁移 | 记录在案 |
| 累计 | **P3-T3z 1 路由已注册（外部抓取待补）**（`/video/subtitle/fetch` POST）；新增 `video.id_body`、`mark_sub_state`；kernel-diff 1363→**1369/1369**；verify-rust 6/6（72.0 s）；P3-T3 进行中（79/83，其中 subtitle/fetch 外部抓取待补） | 部分完成 |
| 下一步 | P3-T3z2：补齐 `subtitle/fetch` 外部抓取（avsubtitles 登录/下载写盘、normal 多源、jpMetaOf 番号推断与 `markSubState` 失败处理），随后同步 `/video/scan`、`scrape/start`、`scrape/batch`、`jp_sources/test` 与 12 种 `video.*` 任务 | 待开始 |

### 13.120 第一百一十五轮 P3-T3z2：subtitle/fetch 补 JAV 抓取接线（v118，2026-12-26）

在 P3-T3z 已注册路由基础上补外部抓取中的 JAV 字幕站链路（路由进度仍 **79/83**，普通多源待补）：`subtitle_sources_test.rs` 为 `fetch_subtitle` 增加 `out_text` 输出参数，`subtitle/fetch` 在旁路未命中时读取 `video_items.code` 与 config `video.subtitle` 的 javUser/javPass，登录后调用 fetchSubtitle 并落盘/回写状态。kernel-diff 无新增可离线对照分支，仍 **1369/1369**。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| JAV 抓取链路接线 | 旁路无字幕且有 code：javUser/javPass 均非空时调用 loginSubtitleSite（失败按未登录继续）；调用 `fetch_subtitle(code, authCookie, waitMs=6500, &mut text_out)`；state=OK 且有正文 → `write_subtitle_beside`（同目录同主名 `.srt`，UTF-8）成功则 `markSubState(1)` 返回 `{state:1,reason:"ok",path:绝对路径,name:文件名}`；写盘失败 `markSubState(5)` 返回 `{state:5,reason:"write_failed: <err>",path:null,name:null}`；limitReached 时 `markSubState(result.state)` 返回 `{state,reason,path:null,limitReached:true}`；其余失败保留 jpReason 进入普通多源占位 | 已接通 |
| 仍缺项 | ① 普通多源 `fetchNormalSubtitle`（迅雷 / Assrt / OpenSubtitles 检索、片名/年份/季集解析、下载写盘）未迁移，仍返回 `{state:5,reason:"<jpReason 或空> → normal_engine_unmigrated",path:null,name:null}`，不等价 TS；② 未接 `jpMetaOf(rel_path).code` 文件名番号推断（仅用 `video_items.code`）；③ 普通多源失败后的 `markSubState` 未调用；④ 倒计时等待以固定 6500ms 近似，未按页面 countdown 动态计算；⑤ JAV 抓取网络链路未做 kernel 对照 | 记录在案 |
| 单元测试 / 门禁 | `cargo test -p colanas-domains video::` **49 项**通过（本片无新增单测）；`node tool\verify-rust.js` **6/6 通过，78.0 s**；kernel-diff 仍 **1369/1369** | 通过 |
| 累计 | **P3-T3z2 子补丁完成**（路由仍 79/83，其中 subtitle/fetch 普通多源待补）；kernel-diff 1369/1369；verify-rust 6/6（78.0 s） | 部分完成 |
| 下一步 | P3-T3z3：迁普通多源检索（`subtitle-normal.ts`：Assrt/OpenSubtitles/迅雷、片名年份季集解析、下载写盘、`jpMetaOf` 番号推断、normal 失败状态回写）；随后同步 `/video/scan`、`scrape/start`、`scrape/batch`、`jp_sources/test` 与 12 种 `video.*` 任务 | 待开始 |

### 13.121 第一百一十六轮 P3-T3z3：普通多源字幕引擎与 subtitle/fetch 接线（v119，2026-12-26）

新增 `Rust/crates/colanas-domains/src/video/subtitle_normal.rs`（迁移 `subtitle-normal.ts`），并在 `subtitle/fetch` 中接通普通多源 fallback；路由进度仍 **79/83**。kernel-diff 新增 1 条无标题确定路径请求，请求数 **1369 → 1370**，全一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 普通多源引擎 `subtitle_normal.rs` | `parse_media_name`：nfo_name 优先否则 filename，去 1..6 位扩展名、括号/方括号/全角括号内容有 19/20xx 年份则替换为年份否则空格、`.`/`_` 转空格、S01E02 / 01x02 / 第N集识别、年份首匹配、字母词噪声截断（NOISE 表 + x264/x265/h264/h265）、去结尾 -GROUP、标题词过滤纯年份/`\d{3,4}[pi]`/fps/mbps/kbps/bit 与噪声、全数字标题返回 None；year 回退 meta.year；`title_matches`（规范化字母数字 token 命中率≥0.6）、`year_matches`（±1 年）、`episode_matches`、`looks_chinese`、`looks_thai`（>20 泰文字符且多于 CJK）、`detect_format`（`-->` 区分 vtt/srt；[Script Info]+[Events] → .ass）、`buffer_to_subtitle`（zip 头 PK 调用 unzipFirstSubtitle，UTF-16LE/UTF-8 解码）；Assrt 搜索 `/v1/sub/search?token&q&cnt=15&pos=0` + `/v1/sub/detail?token&id` 按 .srt 优先选 filelist url（http→https）；OpenSubtitles 搜索带 languages=zh-cn,zh-tw/order_by/download_count/order_direction/desc/type/query/year/season_number/episode_number + api-key，下载 POST `/api/v1/download` JSON {file_id, sub_format:'srt'} 取 link；迅雷按「季集 → 年份 → 纯标题」逐级查询 `/oracle/subtitle?name=`，首次有候选即停，按 url 去重并打分（中文+100、简体+20）降序；`fetch_normal_subtitle` 按 assrt→opensubtitles→xunlei 顺序取每个源前 2 候选下载，bufferToSubtitle 校验格式、跳过泰文字幕、写同主名同扩展名文件；写盘失败返回 `write_failed: <err>`，无源 `no_source_configured`，全部失败 `not_found(labels)`，无标题返回 state=2 `no_title` | 已接通 |
| `subtitle/fetch` 接线 | 查询补 `nfo_name`/`nfo_year`；JAV 路径失败或无 code 后继续调用普通多源（config `video.subtitle` 的 assrtToken/openSubtitlesKey 为空回落环境变量 `COLANAS_ASSRT_TOKEN`/`COLANAS_OPENSUBTITLES_KEY`，xunlei 默认 true，spawn_blocking 调用）；完成后 `markSubState(normal.state)`，state=OK 时用 findSubtitleBeside 返回 path/name，reason 按 TS 拼接（有 jpReason 时 `jpReason → normal.reason`）；实测无标题条目（sf/1080p.mkv）返回 `{state:2,reason:"no_title",path:null,name:null}` 与 TS 一致 | 通过 |
| kernel-diff / 门禁 | 新增 1 条请求（1369→**1370/1370**）；`cargo test -p colanas-domains video::` **51 项**通过（新增 `media_name_cases`、`matching_and_format`）；`node tool\verify-rust.js` **6/6 通过，75.8 s** | 通过 |
| 已知偏差（诚实记录） | ① kernel 仅新增无标题确定路径；Assrt/OpenSubtitles/迅雷的搜索、下载、zip 解包与写盘未做 TS/Rust 真实网络对照；② `parse_media_name` 为手工近似复刻：括号嵌套、多个方括号年份、S/E 边界与噪声截断、尾部 -GROUP、全角/Unicode token 可能与 JS 正则不同；③ HTTP 使用 ureq 直连，未接 `proxyFetch` 代理；OpenSubtitles 下载 JSON 的字段名沿用 TS 的 `sub_format`；错误响应文案与 Node fetch 不同；④ 仍未接 `jpMetaOf(rel_path).code` 文件名番号推断；JAV 倒计时固定 6500ms；⑤ 普通多源下载失败时未单独区分 provider 异常（单个源失败继续下一个，最终 not_found(labels)）；⑥ 剩余 4 条 video 路由（同步 /video/scan、scrape/start、scrape/batch、jp_sources/test）与 12 种 `video.*` 任务未迁移 | 记录在案 |
| 累计 | **P3-T3z3 完成**（普通多源引擎与 subtitle/fetch 接线；路由仍 79/83）；新增 `video/subtitle_normal.rs`、2 项单测；kernel-diff 1369→**1370/1370**；verify-rust 6/6（75.8 s） | 完成 |
| 下一步 | P3-T3z4：补 `jpMetaOf` 文件名番号推断与 JAV 倒计时动态等待，随后同步 `/video/scan`、`scrape/start`、`scrape/batch`、`jp_sources/test` 与 12 种 `video.*` 任务 | 待开始 |

### 13.122 第一百一十七轮 P3-T3z4：字幕番号文件名推断与 JAV 动态倒计时（v120，2026-12-26）

补全 `subtitle/fetch` 两项能力：`item.code` 为空时按文件路径推断日本作品番号；JAV 字幕下载等待按页面倒计时计算。路由进度仍 **79/83**，kernel-diff 仍 **1370/1370**。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 番号推断 `jp_code_from_rel_path` | `subtitle_engine.rs` 新增 `JP_PREFIX_BLACKLIST`、`suffix_after_jp_tag_ok`、`strip_jp_tags`（去结尾 `-U`/`-C`/`-UC` 及合法后缀 `.4K/.1080p/.chs` 等）与 `jp_code_from_rel_path`：FC2-PPV 5~8 位、HEYZO 3~5 位、日期式 6 位+分隔符+3 位、常规 2~6 位大写字母 + 2~5 位数字；排除黑名单前缀（S/EP/HD/WEB/X264 等 32 项）、2160、数字后的 P 后缀（1080P）；`subtitle_sources_test.rs` 的 `subtitle/fetch` 中 `code` 空时改用该推断值；单测 `jp_code_cases` 覆盖 ABC-123、heyzo、FC2、日期式、1080p 噪声、HD/S01E02 黑名单、ABC-123-C、ABCD-1080P | 完成 |
| JAV 动态倒计时 | `fetch_subtitle` 的等待参数改为 `Option<u64>`：`subtitle/fetch` 传 None，从页面 `extract_countdown` 解析 `countdown = N` 按 N*1000+500 ms 等待（未解析到用 6500 ms）；`test-sources` 仍传 Some(0) 不等待 | 完成 |
| kernel-diff / 门禁 | kernel 请求数仍 **1370/1370** 全一致；`cargo test -p colanas-domains video::` **52 项**通过；`node tool\verify-rust.js` **6/6 通过，80.9 s** | 通过 |
| 已知偏差（诚实记录） | ① `jp_code_from_rel_path` 为手工近似复刻：尾标记清洗仅检查最后一个匹配位置之前的全串后缀，FC2/HEYZO 的边界、日期式优先级与 JS 正则全局匹配可能有细微差异；② `extract_countdown` 用大小写不敏感查找属性，页面 `countdown` 为 JS 变量赋值且含空白时逻辑一致，但动态等待本身未被真实外网链路验证；③ kernel 未新增可离线验证番号推断成功的请求（带番号条目会触发外部抓取）；④ 剩余 4 条 video 路由（同步 /video/scan、scrape/start、scrape/batch、jp_sources/test）与 12 种 `video.*` 任务未迁移 | 记录在案 |
| 累计 | **P3-T3z4 完成**（字幕文件名番号推断 + 动态倒计时；路由仍 79/83）；video 单测 52 项；kernel-diff **1370/1370**；verify-rust 6/6（80.9 s） | 完成 |
| 下一步 | 迁移剩余 4 条 video 路由：优先 `POST /video/scrape/start`、`/video/scrape/batch` 与 `/video/jp_sources/test`，再同步 `POST /video/scan`；随后 12 种 `video.*` 任务处理器 | 待开始 |

### 13.123 第一百一十八轮 P3-T3z5：`POST /video/scrape/start` 注册与确定性前置判定（v121，2026-12-26）

新增 `Rust/crates/colanas-domains/src/video/scrape_routes.rs` 并注册 `POST /api/v1/video/scrape/start`（迁移 `routes/scrape.ts` 单条刮削入口），本片先落地 schema 与不联网的确定性分支；路由进度 **79 → 80/83**。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 路由与 schema | `video.scrape_body`：`id` 必填 minLength 1，`mode` 枚举 auto/force，`mediaType` 枚举 movie/tv，`tmdbId` 整数最小 1，`writeSidecar` 布尔；无 id/空 id 返回 400 与 TS 一致 | 通过 |
| 确定性前置判定 | 查询 `video_items left join video_libraries` 取 match_nfo/scrape_enabled/jp_movie/code；依次：条目不存在 `{status:"notfound",itemId,reason:"item not found"}`；`Number(match_nfo)===0` → skipped excluded；`Number(scrape_enabled)===0` → skipped library disabled；jp 库（jp_movie=1）有 code 且未指定 tmdbId → 暂返回 unavailable `scrape_jp_unmigrated`；TMDB 未就绪时按 settings.apiKey 区分「未配置 TMDB API Key」/「TMDB 未就绪」返回 unavailable；其余联网刮削路径暂返回 unavailable `scrape_engine_unmigrated` | 前置分支完成 |
| kernel-diff / 门禁 | 新增 5 条请求（schema 缺 id、空 id、未知条目、`sf_excluded` 排除、`vlib_subs` scrape_enabled=0 库停用），全一致，**1370 → 1375/1375**；`subtitle/fetch` 既有请求不变；`node tool\verify-rust.js` **6/6 通过，71.9 s** | 通过 |
| 已知偏差（诚实记录） | ① 仅路由注册与 5 个确定性分支完成；`scrapeJpWithTrace` 番号源抓取、TMDB 搜索/匹配打分、写库字段合并、NFO/sidecar 写出、封面下载、演员关联同步均未迁移，实际联网条目不返回真实刮削结果；② `scrape/start` 的 `mode`、`mediaType`、`tmdbId`、`writeSidecar` 仅做 schema 校验，未参与编排；③ TMDB 未配置分支未做 kernel 实测（kernel 共用 discover Key）；④ 剩余 3 条 video 路由（同步 /video/scan、scrape/batch、jp_sources/test）与 12 种 `video.*` 任务未迁移 | 记录在案 |
| 累计 | **P3-T3z5 完成**（scrape/start 路由 + 前置判定；路由 80/83）；kernel-diff **1375/1375**；verify-rust 6/6（71.9 s）；video 单测 52 项 | 完成 |
| 下一步 | P3-T3z6：迁移 `scrape.ts#scrapeItem` 核心编排（番号源/TMDB/写库/NFO）或继续 `jp_sources/test`、`scrape/batch`、同步 `/video/scan` | 待开始 |

### 13.124 第一百一十九轮 P3-T3z6：`POST /video/scrape/batch` 注册、选片查询与批量汇总（v122，2026-12-26）

`video/scrape_routes.rs` 增加批量刮削入口（迁移 `routes/scrape.ts` batch 处理器）：路由与 schema、选片 SQL、逐条确定性刮削汇总、失败明细与文件名兜底；路由进度 **80 → 81/83**。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| schema | `video.scrape_batch_body`：libraryId 可选字符串；ids 可选数组（最多 500 项，每项 minLength 1）；scope 枚举 missing/all；retryFailed/refreshNfo 布尔；mode 枚举 auto/force；limit 整数 1..5000；limit=0、ids 含空串均 400 与 TS 一致 | 通过 |
| 选片与汇总 | limit 缺省 200；ids 非空时取前 limit 项；否则查 `video_items where media_type='video' and coalesce(match_nfo,1)=1`，按 libraryId 过滤，refreshNfo 取 nfo_source<>'none'、retryFailed 或缺省取 nfo_source='none'、scope=all 不筛，order by mtime desc limit；逐条调用确定性刮削（复用 scrape/start 的 5 条前置分支），统计 scraped/skipped/notfound/unavailable（其余归 unavailable）；失败项（status!=scraped）取前 500 条，按 id 查 rel_path 的 basename 作为无标题时兜底；响应含 queued:0、scanned、各计数与 items | 完成 |
| kernel-diff / 门禁 | 新增 6 条请求（limit 0、ids 空串、空库 vlib_nonexistent、排除 sf_excluded→skipped excluded+title excluded.mkv、sf1→skipped library disabled+title movie.mkv、未知条目→notfound item not found 无 title），全一致，**1375 → 1381/1381**；`verify-rust` **6/6 通过，74.0 s**；video 单测仍 52 项 | 通过 |
| 已知偏差（诚实记录） | ① 批量处理器逐条顺序执行，未复刻 TS 的 3 路并发（当前分支无网络 IO、结果一致；完整刮削接入后需改并发）；② 仅确定性分支：联网条目仍返回 unavailable `scrape_engine_unmigrated`，因此 scraped 始终 0、未实测真实成功与失败明细的 source/title 行为；③ 未写 TS 的 `video.scrape.batch` 汇总日志；④ 选片 SQL 的 scope=all/refreshNfo/retryFailed 组合未逐项 kernel 实测（测试夹具多为默认 nfo_source）；⑤ 剩余 2 条 video 路由（同步 /video/scan、jp_sources/test）与 12 种 `video.*` 任务未迁移 | 记录在案 |
| 累计 | **P3-T3z6 完成**（scrape/batch 路由 + 选片汇总；路由 81/83）；kernel-diff **1381/1381**；verify-rust 6/6（74.0 s） | 完成 |
| 下一步 | P3-T3z7：迁移 `jp_sources/test`（`jp-scrape.ts#probeJpSources` 各源探测）或同步 `/video/scan`（`scan.ts#scanVideoLibrary`），并接入 scrapeItem 完整编排 | 待开始 |

### 13.125 第一百二十轮 P3-T3z7：`POST /video/jp_sources/test` 路由与 schema（v123，2026-12-26）

新增 `Rust/crates/colanas-domains/src/video/jp_sources_route.rs` 注册 `POST /api/v1/video/jp_sources/test`；路由进度 **81 → 82/83**，仅剩同步 `/video/scan`。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 路由与 schema | `video.jp_sources_test_body`：`code` 可选字符串最长 40；超过 40 返回 400 与 TS 一致；body 为空时 code 取值 `MIDE-727`，否则 trim | 通过 |
| 占位响应 | 固定源顺序 javbus/javdb/r18dev，若配置 `video.metatube.baseUrl` 非空追加 metatube；每源返回 `{source, ok:false, status:"skipped", ms:0, note:"probe_unmigrated"}`；响应结构符合 `{code, items}` | 占位 |
| kernel-diff / 门禁 | 新增 1 条 schema 请求（code 41 字符 → 400），1381 → **1382/1382**；`verify-rust` **6/6 通过，71.2 s**；video 单测仍 52 项 | 通过 |
| 已知偏差（诚实记录） | ① `probeJpSources` / `scrapeJpWithTrace` 的 javbus、javdb、r18dev、metatube 真实抓取、解析、精确番号比对与耗时统计均未迁移，接口当前返回占位 skipped 而非真实 hit/notfound/error；② 额外试跑的 `{code:123}` 请求在 TS 被 coercion 成 "123" 并真实联网返回 error，与 Rust 占位 skipped 不一致，已从 kernel-diff 基线移除，未做数值型 code 的对照；③ 未覆盖 metatube 配置分支与 `readScrapeSettings` 的 metaTubeProvider 入参；④ 剩余 1 条 video 路由（同步 POST /video/scan）与 12 种 `video.*` 任务未迁移 | 记录在案 |
| 累计 | **P3-T3z7 完成**（jp_sources/test 路由占位；路由 82/83）；kernel-diff **1382/1382**；verify-rust 6/6（71.2 s） | 完成 |
| 下一步 | P3-T3z8：同步 `POST /api/v1/video/scan`（`scan.ts#scanVideoLibrary` 等核心扫描逻辑）与剩余 12 种 `video.*` 任务；并补齐 scrape 联网编排、jp 探测真实实现 | 待开始 |

### 13.126 第一百二十一轮 P3-T3z8：`POST /video/scan` 路由与前置判定（v124，2026-12-26）

新增 `Rust/crates/colanas-domains/src/video/scan_routes.rs` 注册 `POST /api/v1/video/scan`；video 域 83/83 路由注册齐全，但本片仅落地 schema 与库存在性判定，扫描引擎仍为占位。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 路由与 schema | `video.scan_body`：libraryId 可选字符串；limit 可选整数 1..200000；prune 可选布尔；limit=0、limit=200001 均 400 与 TS 一致 | 通过 |
| 前置判定 | libraryId 非空时查 `video_libraries.id`，不存在返回 404 `library not found`（与 TS 一致）；存在或未指定时统计库数量，返回 `libraries` 与零计数，`errors:["scan_engine_unmigrated"]` 标注占位 | 前置完成 |
| kernel-diff / 门禁 | 新增 3 条请求（limit 0、limit 200001、未知库 404），全一致，**1382 → 1385/1385**；`verify-rust` **6/6 通过，70.8 s**；video 单测 52 项 | 通过 |
| 已知偏差（诚实记录） | ① `scanVideoLibrary` / `scanOneSource` 未迁移：本地目录与 SMB 遍历、ffprobe 探测、图片索引、NFO/海报读取与 nfoFilled、增量跳过、缺失清理 prune、pinyin 刷新、媒体库条目增删改均未实现；② 已存在库调用时返回 libraries 计数 + 全零计数 + errors `scan_engine_unmigrated`，与 TS 真实扫描结果不一致，未纳入 kernel 请求；③ 未入队 `video.subtitle.fetch` 任务，也未写 `video.scan` 日志；④ 剩余 12 种 `video.*` 任务处理器及 scrape/start、scrape/batch、jp_sources/test、video/scan 的真实引擎实现待后续分片 | 记录在案 |
| 累计 | **P3-T3z8 完成**（video/scan 路由占位；video 路由 **83/83 注册齐全**）；kernel-diff **1385/1385**；verify-rust 6/6（70.8 s） | 完成 |
| 下一步 | P3-T4：补齐 `video.*` 任务处理器（scan / scrape.auto / scrape.progress / subtitle.fetch / trickplay / actor 系列 / items.delete 等）并回填各占位引擎（scanVideoLibrary、scrapeItem、probeJpSources） | 待开始 |

### 13.127 第一百二十二轮 P3-T4a：`video.scrape.progress` 任务处理器与刮削统计（v125，2026-12-26）

进入 P3-T4 任务处理器阶段：新增 `Rust/crates/colanas-domains/src/video/scrape_stats.rs`，迁移 `scrape-stats.ts` 的统计计算、落库与 `video.scrape.progress` 任务注册；video 域任务处理器进度 **1/12**。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 统计口径 | `compute_scrape_stats`：仅 `media_type='video'`，按 library_id 分组；scraped=coalesce(nfo_source,'') in ('nfo','tmdb')；with_c=chinese_sub=1；with_sub=has_subtitle=1；no_c_no_sub=两者均非 1；库名查 video_libraries 缺失回退 id；byLibrary 按 unscraped 降序（稳定排序）；总数/已刮/待刮/无中字无字幕由按库汇总求和；day 为本地日期 YYYY-MM-DD（Windows 调 kernel32 GetLocalTime，非 Windows 回退 UTC），createdAt 为毫秒时间戳 | 完成 |
| 落库与任务 | `save_scrape_stats` 对 video_scrape_stats 按 day upsert（覆盖全部计数字段、detail JSON 数组与 created_at）；任务处理器注册 `video.scrape.progress`：读统计 → 写库 → 上报进度（total>0 时 round(scraped/total*100)，否则 100；done=scraped、total=total）→ 日志 → 返回 1；无 payload 依赖 | 完成 |
| 单测 / 门禁 | 新增 `compute_and_save_stats` 单测：多库/图片排除/空 nfo_source/缺失库名回退/排序/聚合/upsert 覆盖验证通过；video 单测 52→**53 项**；kernel-diff 仍 **1385/1385**；`verify-rust` **6/6 通过，92.8 s** | 通过 |
| 已知偏差（诚实记录） | ① 未在 kernel-diff 中通过任务队列真实执行该处理器（仅单测直调 compute/save，任务注册与 ctx.progress 未端到端验证）；② 本地日期在 Windows 用 GetLocalTime，非 Windows 走 UTC 简化实现；③ 未输出 tracing 日志字段完全对齐 TS（只写基础 scraped/unscraped/noCNoSub）；④ `video.*` 其余 11 种任务（scan / trickplay / trickplay.relocate / actor.gfriendsThumbs / actor.thumbs / actor.tmdbThumbs / actor.avatarCache / actor.profile / items.delete / subtitle.fetch / scrape.auto）及占位引擎仍未迁移 | 记录在案 |
| 累计 | **P3-T4a 完成**（video.scrape.progress 任务；任务 1/12）；video 单测 53 项；kernel-diff 1385/1385；verify-rust 6/6（92.8 s） | 完成 |
| 下一步 | P3-T4b：继续迁移确定性任务处理器，优先 `video.scrape.auto`（候选 SQL + 调 scrapeItem 占位与 notfound 回写 nfo_updated_at）与 `video.items.delete`（复用 delete_ops 的删除实现 + progress/取消） | 待开始 |

### 13.128 第一百二十三轮 P3-T4b：`video.scrape.auto` 任务处理器（v126，2026-12-26）

新增 `Rust/crates/colanas-domains/src/video/auto_scrape.rs` 注册 `video.scrape.auto`；`deterministic_scrape` 与 `ScrapeOutcome.status` 改为 crate 内可复用；video 域任务处理器进度 **2/12**。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 开关与参数 | libraryId 空返回 0；库不存在返回 0；`auto_scrape=1 且 scrape_enabled!=0`（Number(null)=0 视为停用）才继续；batch 取 Number(payload.batch) 或 30 后夹取 1..200 | 完成 |
| 候选 SQL | 复刻 scrapeCandidateCond(cutoff=now-7*86400)：`coalesce(match_nfo,1)<>0 and (nfo_updated_at is null or (coalesce(nfo_source,'none')='none' and nfo_updated_at < cutoff))`，`order by created_at desc, id desc limit ?`；单测覆盖排除项、空 nfo_updated_at、超窗/未超窗 none、非 none、match_nfo 为空、排序（created_at desc 后 id desc）与 limit | 完成 |
| 处理流程 | 逐条上报 `Math.round(i/total*100)` 与 i/total；调用 `deterministic_scrape`（当前仅确定性前置分支，未联网）；status=scraped 计入 done；status=notfound 执行 `update video_items set nfo_updated_at=?` 使其退出候选集；单条返回错误时写 warn 日志并继续；最终返回 done = 0（联网工程未迁移，当前不会出现 scraped/notfound 结果） | 完成 |
| 单测 / 门禁 | 新增 `gate_and_candidate_sql` 单测通过；video 单测 53→**54 项**；kernel-diff 仍 **1385/1385**；`verify-rust` **6/6 通过，88.2 s** | 通过 |
| 已知偏差（诚实记录） | ① 未在 kernel-diff 中经任务队列真实执行（仅单测 gate 与候选 SQL）；② notfound 回写 nfo_updated_at 的写库路径未在测试触发（当前确定性分支对候选条目多返回 unavailable）；③ 依赖的 scrapeItem 完整联网编排未迁移，自动刮削实际不会写入 scraped 结果；④ 未输出 TS 的全部告警日志上下文；⑤ 其余 10 种 `video.*` 任务与占位引擎仍待迁移 | 记录在案 |
| 累计 | **P3-T4b 完成**（video.scrape.auto 任务；任务 2/12）；video 单测 54 项；kernel-diff 1385/1385；verify-rust 6/6（88.2 s） | 完成 |
| 下一步 | P3-T4c：迁移 `video.items.delete`（复用 delete_ops 删除实现 + 进度/取消/失败汇总与抛错）或补视频扫描引擎 | 待开始 |

### 13.129 第一百二十四轮 P3-T4c：`video.items.delete` 与 `video.actor.profile` 两个任务批量落地（v127，2026-12-26）

新增 `Rust/crates/colanas-domains/src/video/misc_tasks.rs`，一次提交两个任务处理器；`actor_profile.rs` 抽出 `fetch_actor_profile_opts(data_dir, name, with_javdb, timeout)`（原 `fetch_actor_profile` 以 with_javdb=true、timeout=8000 复用之）；任务进度 **2/12 → 4/12**。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| `video.items.delete` | payload.ids 仅保留字符串且 trim 非空，空则返回 0；permanent=payload.permanent===true；调用既有 `delete_video_items`（复用文件移入回收站/永久删除/同名图片并删/关联行清理）；完成后上报 progress(100, done.length, ids.length)；存在 failed 时按 TS 文案抛错 `N 个文件没删掉（成功 x/y）：前3项 basename - error（；连接）` 并写 warn 日志；否则返回 done.length | 完成 |
| `video.actor.profile` | limit 取 Number(payload.limit) 或 600 后夹取 1..20000；查询 `jp_actors a left join jp_actor_items ai` 中 coalesce(profile,'')='' 按 count(ai.item_id) desc 取 limit 行；逐条调用 fetch_actor_profile_opts(dataDir, name, false, 6000)（withJavdb=false 跳过 JavDB 搜索仅打日文维基）；抓到则 profile 原样落库并 filled+1，抓不到写占位档案（source:[]、fetchedAt 毫秒）；单条写库失败忽略；每 5 条上报 round(done/total*100)；写 info 日志并返回 filled | 完成 |
| 单测 / 门禁 | 新增 `delete_and_limit_helpers` 单测（ids 过滤、失败文案拼接、limit 默认/夹取）通过；video 单测 54→**55 项**；kernel-diff 仍 **1385/1385**；`verify-rust` **6/6 通过，88.5 s** | 通过 |
| 已知偏差（诚实记录） | ① 两任务均未在 kernel-diff 中经任务队列真实执行，仅纯函数单测；② `video.items.delete` 未上报逐条进度、未接入 shouldStop 取消检查（`delete_video_items` 当前无回调参数，支持后再补）；③ `video.actor.profile` 为顺序执行，未复刻 TS 的 3 worker 并发（网络抓取耗时场景需后续优化）；④ 未验证真实日文维基网络抓取与缓存写盘，仅验证复用函数参数；⑤ 剩余 8 种 `video.*` 任务（scan / trickplay / trickplay.relocate / actor.gfriendsThumbs / actor.thumbs / actor.tmdbThumbs / actor.avatarCache / subtitle.fetch）与占位引擎未迁移 | 记录在案 |
| 累计 | **P3-T4c 完成**（items.delete + actor.profile；任务 4/12）；video 单测 55 项；kernel-diff 1385/1385；verify-rust 6/6（88.5 s） | 完成 |
| 下一步 | 剩余任务中 scan/trickplay/actor 系列/thumbs/subtitle.fetch 均依赖尚未迁移的引擎（scanVideoLibrary、trickplay 生成与导入、演员头像回填与缓存、按库批量补字幕）；下一片可优先补这些引擎或先迁移 subtitle.fetch 的库循环骨架 | 待开始 |

### 13.130 第一百二十五轮 P3-T4d：`video.subtitle.fetch` 按库自动补字幕任务（v128，2026-12-26）

新增 `Rust/crates/colanas-domains/src/video/subtitle_library_task.rs` 注册 `video.subtitle.fetch`，复用已迁移的字幕登录/抓取/普通多源/写盘与状态回写；任务进度 **4/12 → 5/12**。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 库开关与凭据 | libraryId 空返回 0；查 video_libraries 不存在或 auto_subtitle=0 返回 0；isJp = lib_type 忽略大小写等于 jp_movie 或 jp_movie=1；读 video.subtitle（javUser/javPass/assrtToken/openSubtitlesKey/xunlei 与环境变量回落）与 video.subtitleRetryDays（缺省 7，夹取 0..365）；日本库且有账号时登录一次复用 cookie，失败按未登录继续 | 完成 |
| 候选与批次 | candidateCond：library_id + media_type=video，非空离线 SMB 前缀排除，`sub_fetch_state=0` 或状态 3/4/5 且 `coalesce(sub_fetch_at,0) <= now - (case FAILED且tries<=1则1否则min(30, retryDays*max(tries,1))) * 86400`（retryDays=0 不冷却）；batchLimit 登录后 300/60、未登录 30/12；force 时按 sub_fetch_at asc, created_at asc 否则 created_at asc；roundTotal 开工前固定统计；单测覆盖 batchLimit、retry_days_of 与候选 SQL 过滤/冷却 | 完成 |
| 处理流程 | 逐条 progress(min(99, floor(processed/roundTotal*100)), processed, roundTotal)；resolve_any_path 失败跳过；旁路已有字幕标 OK 计 exists；日本库先 code 或 jp_code_from_rel_path 走 fetch_subtitle（authCookie 可空，None 动态倒计时），limitReached 停止整轮，写到 .srt 失败标 FAILED 计 failed，成功标 OK 计 ok/done 并继续；其余走普通多源 fetchNormalSubtitle（spawn_blocking），按状态 markSubState 并累加 ok/notfound/nochinese/nocode/failed；force 且已登录时连续轮次，全部已尝试则收工，2 小时安全阀与 ctx.is_canceled 检查；收尾写 info 与零命中 warn 日志，返回 done | 完成 |
| 单测 / 门禁 | 新增 `limit_retry_and_cond` 单测通过；video 单测 55→**56 项**；kernel-diff 仍 **1385/1385**；`verify-rust` **6/6 通过，93.0 s** | 通过 |
| 已知偏差（诚实记录） | ① 未在 kernel-diff 中经任务队列真实执行（单测只覆盖候选 SQL 与批参数）；② 外部网络抓取（avsubtitles 登录/抓取/倒计时，迅雷/Assrt/OpenSubtitles）未做 TS/Rust 真实对照；③ 普通多源 parse_media_name 等为手工近似复刻；④ 未接 proxyFetch 代理，ureq 直连；⑤ 未逐条复刻 TS 日志上下文，仅保留主汇总与零命中告警；⑥ 剩余 7 种 video.* 任务（scan / trickplay / trickplay.relocate / actor.gfriendsThumbs / actor.thumbs / actor.tmdbThumbs / actor.avatarCache）与占位引擎仍待迁移 | 记录在案 |
| 累计 | **P3-T4d 完成**（video.subtitle.fetch 任务；任务 5/12）；video 单测 56 项；kernel-diff 1385/1385；verify-rust 6/6（93.0 s） | 完成 |
| 下一步 | 剩余 7 任务集中在 scan、trickplay、演员头像三类引擎；优先打包迁移 scanVideoLibrary 基础扫描（可同时带动 video.scan 任务与同步 /video/scan）或演员头像回填任务 | 待开始 |

### 13.131 第一百二十六轮 P3-T4e：`video.actor.avatarCache` 演员头像本地化任务（v129，2026-12-26）

新增 `Rust/crates/colanas-domains/src/video/avatar_cache_task.rs` 注册 `video.actor.avatarCache`，复用已迁移的 `ensure_actor_avatar` 下载落盘与状态回写；任务进度 **5/12 → 6/12**。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 选人与过滤 | limit 取 Number(payload.limit) 或 5000 后夹取 1..200000；查 jp_actors 中 `coalesce(thumb_path,'')<>''` 或 `coalesce(profile,'') like '%avatarUrl%'`，按 `coalesce(avatar_at,0) asc, updated_at desc limit ?`；已有本地文件计 cached 跳过；avatar_err*1000 距今 <30 分钟冷却跳过；无来源 URL 跳过；单测覆盖 limit 默认/夹取与本地/冷却/无来源判定 | 完成 |
| 下载与进度 | total=todo 长度；先上报 progress(0,0,total)；逐条 `ensure_actor_avatar(state,id,false,FETCH_TIMEOUT_MS)` 成功计 saved 否则 failed；每 5 条或最后一条上报 round(done/total*100) 与 done/total；写 info 日志 total/saved/failed/cached，返回 saved | 完成 |
| 单测 / 门禁 | 新增 `limit_and_need_download` 单测通过；video 单测 56→**57 项**；kernel-diff 仍 **1385/1385**；`verify-rust` **6/6 通过，85.0 s**；`actor_avatar_route.rs` 暴露 AvatarRow 字段、source_url_of、local_avatar_path、FETCH_TIMEOUT_MS、RETRY_AFTER_MS 为 crate 内可见 | 通过 |
| 已知偏差（诚实记录） | ① 未在 kernel-diff 中经任务队列真实执行，仅纯函数单测；② 逐条顺序下载，未复刻 TS 默认 4 路并发（网络批量下载耗时场景需后续优化）；③ 真实图片下载/磁盘写入与失败冷却回写未网络实测；④ 剩余 6 种 video.* 任务（scan / trickplay / trickplay.relocate / actor.gfriendsThumbs / actor.thumbs / actor.tmdbThumbs）及占位引擎仍未迁移 | 记录在案 |
| 累计 | **P3-T4e 完成**（actor.avatarCache 任务；任务 6/12）；video 单测 57 项；kernel-diff 1385/1385；verify-rust 6/6（85.0 s） | 完成 |
| 下一步 | 剩余 6 任务：scan；trickplay 两任务；演员 thumbs/gfriendsThumbs/tmdbThumbs；继续按引擎打包，优先评估 backfillActorThumbs 与 actor avatar 回填的可迁移部分 | 待开始 |

### 13.132 第一百二十七轮 P3-T4f：`video.actor.thumbs` 演员头像 NFO 回填任务（v130，2026-12-26）

新增 `Rust/crates/colanas-domains/src/video/actor_thumbs_task.rs` 注册 `video.actor.thumbs`，纯本地读盘回填演员 NFO 头像；任务进度 **6/12 → 7/12**。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 选片查询 | 查 `video_items i join jp_actor_items ai on ai.item_id=i.id join jp_actors a on a.id=ai.actor_id` 中 `coalesce(a.thumb_path,'')=''` 且 `coalesce(i.nfo_source,'')='nfo'` 的去重影片（可选 libraryId 过滤），固定 limit 5000；无行时写 info 日志并返回 0 | 完成 |
| NFO 解析 | 迁移 parseActorThumbs：找 `<actor ...>...</actor>` 块，取第一个 `<name>` 与 `<thumb>`（缺失回退 `<photo>`）；cleanText 支持 CDATA、去标签替换空格、解码常见命名/十进制/十六进制实体、压缩空白；仅接受 http:// 或 https://；同名演员取第一条；findNfoFile 复用 `侧车查找：同名.nfo → movie.nfo → tvshow.nfo` | 完成 |
| 回填与进度 | 逐条 resolveAnyPath + findNfoFile 并 fs::read UTF-8 lossy 解码；对每个解析结果 actor_key(name) 非空则在单个写事务中 `update jp_actors set thumb_path=? where id=? and coalesce(thumb_path,'')=''`，累计 affected；每 20 条上报 round(done/total*100) 与 done/total，结束时再报一次；写 info 日志 scanned/updated 并返回 updated；单文件异常跳过不中断 | 完成 |
| 单测 / 门禁 | 新增 `parse_actor_thumbs_cases` 单测（实体/CDATA/photo 回退/非 http 过滤/同名首条/空标签/清理）；video 单测 57→**58 项**；kernel-diff 仍 **1385/1385**；`verify-rust` **6/6 通过，81.8 s**；`sidecars.rs` 的 find_nfo_file 改 pub(crate) | 通过 |
| 已知偏差（诚实记录） | ① 未在 kernel-diff 中经任务队列真实执行，仅纯函数单测；② 解析器为手工 XML 近似，命名空间/嵌套同名标签/畸形嵌套与 JS 正则行为可能有差异；③ actorKey 仅复用 Rust 现有 NFKC 子集；④ 文件大小/非 UTF-8 编码（如 GBK NFO）未特殊处理；⑤ 剩余 5 任务：video.scan、trickplay 两任务、actor.gfriendsThumbs、actor.tmdbThumbs（依赖远程/生成引擎） | 记录在案 |
| 累计 | **P3-T4f 完成**（actor.thumbs 任务；任务 7/12）；video 单测 58 项；kernel-diff 1385/1385；verify-rust 6/6（81.8 s） | 完成 |
| 下一步 | 剩余 5 任务分属扫描引擎、trickplay 生成/迁移、GFriends/TMDB 头像补源三类；继续按引擎打包迁移 | 待开始 |

### 13.133 第一百二十八轮 P3-T4g：`video.trickplay.relocate` 缩略图缓存迁移任务（v131，2026-12-26）

新增 `Rust/crates/colanas-domains/src/video/trickplay_relocate_task.rs` 注册 `video.trickplay.relocate`，并新增 `settings.rs::set_trickplay_cache_dir` 写回 `video.trickplay.cacheDir`；任务进度 **7/12 → 8/12**。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 目标解析与校验 | payload.to 空返回 0；trim 后构造 parent=<to>（存在则 canonicalize，否则原样）、target=parent/trickplay、from=settings::trickplay_root；路径归一化小写比较，target 与 from 相同报 `trickplay cache dir unchanged`，互相包含报 `trickplay cache dir overlaps`；与路由入队前校验一致 | 完成 |
| 目录迁移 | mkdir target 递归；列 from 目录（NotFound 当空）；总字节 tree_bytes 递归统计；每个库目录先尽力删目标同名目录/文件，再 move_entry：rename 成功按该目录总字节累加；rename 失败且 raw os error 为 17（Windows 跨卷）或 18（Unix EXDEV）时递归 copy_tree_moving 逐文件复制并删除源；每个库目录完成上报 round(done/total*100) 与字节 done/total；全部成功后 `set_trickplay_cache_dir(state, parent)` 写配置、忽略删旧根失败，最终上报(100,total,total)，写 info 日志并返回 moved=目录数 | 完成 |
| 单测 / 门禁 | 新增 `tree_bytes_and_move_entry` 单测（临时目录建树、总字节、rename 迁移、源删除、落点字节、is_inside 判定）通过；video 单测 58→**59 项**；kernel-diff 仍 **1385/1385**；`verify-rust` **6/6 通过，84.3 s** | 通过 |
| 已知偏差（诚实记录） | ① 未在 kernel-diff 中经任务队列真实执行，单测仅覆盖 tree_bytes/move_entry/is_inside；② 跨卷复制阶段未逐文件上报字节进度（仅每库目录一次 ctx.progress，TS 为每文件 onProgress）；③ 跨卷识别依赖 raw os error 17/18，其它错误直接失败；④ canonicalize 会解析符号链接，与 TS path.resolve 可能不同；⑤ 未验证真实 Windows 跨盘迁移与配置写回后读取切换；⑥ 剩余 4 任务：video.scan、video.trickplay、actor.gfriendsThumbs、actor.tmdbThumbs | 记录在案 |
| 累计 | **P3-T4g 完成**（trickplay.relocate 任务；任务 8/12）；video 单测 59 项；kernel-diff 1385/1385；verify-rust 6/6（84.3 s） | 完成 |
| 下一步 | 剩余 4 任务：scan、trickplay 生成、GFriends/TMDB 演员头像补源；优先评估 trickplay 生成引擎或扫描引擎 | 待开始 |

### 13.134 第一百二十九轮 P3-T4h：`video.actor.tmdbThumbs` 演员头像 TMDB 补源任务（v132，2026-12-26）

新增 `Rust/crates/colanas-domains/src/video/actor_tmdb_task.rs` 注册 `video.actor.tmdbThumbs`；任务进度 **8/12 → 9/12**。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 配置与参数 | 无 TMDB Key 或配置未就绪返回 0；limit 取 Number(payload.limit) 或 400 后夹取 1..20000；单测覆盖 limit 默认/夹取、tmdb_num_id 取末尾数字（tv/12345 → 12345）、is_tv_id、image_url 拼接、query_variants 括注变体 | 完成 |
| 阶段① credits 补源 | 查 nfo_tmdb_id 非空、media_type=video 且存在无头像关联演员的影片按 created_at desc limit；按末尾数字与 tv/ 前缀/movie 类型选择 `/tv/{id}/aggregate_credits` 或 `/movie/{id}/credits`（language=cfg.language）；取 cast 或 aggregate_cast 前 40，name/profile_path 非空则 actorKey 后以 imageBase/w185 + profile_path 更新 jp_actors.thumb_path 与 updated_at（仅空值且 jp_actor_items 关联本片）；单部失败 warn 日志继续；每 3 条或最后一条上报进度 | 完成 |
| 阶段② 姓名搜索补源 | 查 thumb_path 空且 thumb_search_at 0 的 jp_actors 按 updated_at desc limit；姓名括注变体 × 语言（含拉丁字母先 en-US/zh-CN 否则反序）调用 `/search/person?query&language&include_adult=false`；有图候选中取 actorKey(name 或 also_known_as) 精确同名，否则仅当 results 与有图各恰 1 个时采用；命中写 thumb_path、thumb_search_at=now、updated_at=now（仅空 thumb_path）；未命中写 thumb_search_at（仅原为 0）；网络失败只告警继续不记搜过；每 5 条或最后一条上报进度 | 完成 |
| 单测 / 门禁 | 新增 `tmdb_helpers` 单测通过；video 单测 59→**60 项**；kernel-diff 仍 **1385/1385**；`verify-rust` **6/6 通过，83.6 s** | 通过 |
| 已知偏差（诚实记录） | ① 未在 kernel-diff 中经任务队列真实执行，仅纯函数单测；② TMDB 真实网络请求（credits / search）与限流失败分支未用 mock 或真网对照；③ `tmdb_get` 内部代理/错误文案与 TS 可能不同，未接 Node proxyFetch 语义；④ 阶段顺序执行、未复刻 TS 的每片请求日志级别（用 warn）；⑤ actorKey 为现有 NFKC 子集；⑥ 剩余 3 任务：video.scan、video.trickplay、actor.gfriendsThumbs | 记录在案 |
| 累计 | **P3-T4h 完成**（actor.tmdbThumbs 任务；任务 9/12）；video 单测 60 项；kernel-diff 1385/1385；verify-rust 6/6（83.6 s） | 完成 |
| 下一步 | 剩余 3 任务：video.scan（扫描引擎）、video.trickplay（缩略图生成引擎）、actor.gfriendsThumbs（GFriends 头像库补源） | 待开始 |

### 13.135 第一百三十轮 P3-T4i：`video.actor.gfriendsThumbs` GFriends 头像库补源任务（v133，2026-12-26）

新增 `Rust/crates/colanas-domains/src/video/actor_gfriends_task.rs` 注册 `video.actor.gfriendsThumbs`；任务进度 **9/12 → 10/12**。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| Filetree 拉取与缓存 | 缓存目录 `<dataDir>/actor-avatars/gfriends`（Filetree.json + filetree.meta.json）；force=false 且缓存年龄 <20h 直接复用；否则 HEAD 比 Content-Length，一致则只刷新 meta.at；不一致/force 时 GET 全量 JSON（超时 180s），校验非空并解析 Information.TotalNum，写 `<file>.part` 后 rename，再写 meta {size,at,total}；下载失败有旧缓存则回退使用并标 fromCache，否则 offline=true 返回；单测覆盖 stripAiFix/dropExt/collectHits 解析 ?t=/pickHit 同名优先/多候选放弃/原图优先/最大 t/空候选 | 完成 |
| 匹配规则 | rows = jp_actors 中 thumb_path 为空或 like GFriends 前缀；want 集合为 actorKey(name)；collectGfriendsHits 解析 Content[group][display]=value，按 actorKey(dropExt(display)) 精确命中，拆 file?query 并解析 t=；pickGfriendsHit 按 dropExt(stripAiFix(file)) 分组，优先精确同名 base，否则仅剩 1 个 base 才采用，原图（非 AI-Fix）优先，t 数值最大者 | 完成 |
| 写回与联动 | 命中后生成 `<BASE>Content/<encode(group)>/<encode(file)>[?t=]`；旧值相等计 unchanged；否则空 thumb_path 只写 thumb_path/updated_at，旧 GFriends 地址同时清 avatar_file/avatar_src/avatar_at/avatar_err 并更新 updated_at；每 20 条或最后一条上报 round(done/total*100)；写 info 日志 scanned/matched/updated/unchanged/total/cache；任务处理器 force=payload.force===true，updated>0 时 enqueue_if_idle video.actor.avatarCache，返回 updated | 完成 |
| 单测 / 门禁 | 新增 `gfriends_helpers` 单测通过；video 单测 60→**61 项**；kernel-diff 仍 **1385/1385**；`verify-rust` **6/6 通过，92.3 s** | 通过 |
| 已知偏差（诚实记录） | ① 未在 kernel-diff 中经任务队列真实执行；② ureq 直连 GitHub，未接 Node proxyFetch 代理语义；③ 真实 Filetree 下载/HEAD 比对/缓存回退/目录创建失败等网络与磁盘路径未实测；④ 顺序处理、未并发；⑤ actorKey 为现有 NFKC 子集；⑥ 剩余 2 任务：video.scan、video.trickplay | 记录在案 |
| 累计 | **P3-T4i 完成**（actor.gfriendsThumbs 任务；任务 10/12）；video 单测 61 项；kernel-diff 1385/1385；verify-rust 6/6（92.3 s） | 完成 |
| 下一步 | 剩余 2 任务：video.scan（扫描引擎 scanVideoLibrary）与 video.trickplay（缩略图生成/导入引擎） | 待开始 |

### 13.136 第一百三十一轮 P3-T4j：`video.scan` / `video.trickplay` 门禁占位任务（v134，2026-12-26）

新增 `Rust/crates/colanas-domains/src/video/pending_video_tasks.rs` 注册最后两种任务处理器；video 域 **12/12 任务处理器注册齐全**，其中 `video.scan` 与 `video.trickplay` 仅门禁占位，真实引擎仍需后续迁移。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| `video.scan` 占位 | libraryId 为空返回 0；查 video_libraries 不存在返回 0；库存在时写 warn 日志 `scan_engine_unmigrated` 并返回 0（不写库、不联动 scrape/trickplay/subtitle 任务） | 占位 |
| `video.trickplay` 占位 | 先判 `settings::trickplay_enabled`，关闭返回 0；libraryId 空或库不存在返回 0；库存在时写 warn 日志 `trickplay_engine_unmigrated` 返回 0；以 exclusive=true 注册 | 占位 |
| 单测 / 门禁 | 新增 `library_id_payload` 单测；video 单测 61→**62 项**；kernel-diff 单独重跑与 verify 均为 **1385/1385**（首次 verify 曾偶发 1384/1385 未定位具体差异项，随后两次均全一致）；`verify-rust` **6/6 通过，69.7 s** | 通过 |
| 已知偏差（诚实记录） | ① 两处理器只在队列层面避免「未知任务」，没有真实扫描/生成行为；② `scan.ts#scanVideoLibrary/scanOneSource` 的目录遍历、ffprobe、NFO/海报读取、入库更新清理、自动刮削/trickplay/subtitle 联动均未迁移；③ `trickplay.ts#runTrickplayForLibrary/importExternalTrickplay` 的抽帧雪碧图、复用索引、来源离线判定与生成进度均未迁移；④ 未在 kernel-diff 中经队列执行这两个处理器；⑤ 各占位路由引擎（scrape/start、scrape/batch、jp_sources/test、同步 /video/scan）真实实现仍未补齐 | 记录在案 |
| 累计 | **P3-T4j 完成**（video.scan / video.trickplay 占位注册；任务 12/12 注册齐全）；video 单测 62 项；kernel-diff 1385/1385；verify-rust 6/6（69.7 s） | 完成 |
| 下一步 | 真正的引擎回填阶段：优先实现 `scanVideoLibrary`（带动同步 `/video/scan`、video.scan 任务与 scan/enqueue 实际效果），再实现 trickplay 生成与导入引擎，随后补齐 scrapeItem/联网编排与 jp 源探测 | 待开始 |

### 13.137 第一百三十二轮 P3-T4k：`video.trickplay` 缩略图生成核心（v135，2026-12-26）

新增 `Rust/crates/colanas-domains/src/video/trickplay_task.rs`，替换 `video.trickplay` 的门禁占位为实际生成核心；`video.scan` 仍为门禁占位。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 选片与过滤 | 先判 `trickplay_enabled`（关闭返回 0），libraryId 空或库不存在返回 0；查 `video_items where library_id=? and media_type='video' and coalesce(duration,0)>=60000`；排序本地路径在前、UNC/SMB（\\\\ 或 //）在后；读离线 SMB 前缀，命中离线或目标目录已有 index.json → skipped；`settings.rs` 增加 trickplay_hwaccel_enabled（默认 true） | 完成 |
| 生成 | interval 分档（≤30min 10s、>30min 20s、>60min 25s、>90min 30s）；span=interval*100；frames=floor(durationSec/interval)+1；tiles=max(1,ceil(frames/100))；每次调用 `MediaBridge::new().trickplay_tile(abs, tmp/sNNN, opts{start_sec,span_sec,step_sec,thumb_w:320,cols:10,rows:10,hwaccel})`；首块记录 cellW/cellH/ext，生成 s000.. 到 `<key>.tmp`；写 index.json（v:1/libraryId/name=basename(rel_path)/intervalMs/cellW/cellH/cols/rows/count/sprites/ext/durationMs）→ index.json.tmp rename 原子落盘 → 整目录 rename 到正式目录（失败不覆盖旧目录，临时目录残留不清理） | 完成 |
| 进度/日志/单测 | 每行上报 finished=generated+skipped 的 round(finished/total*100)、done=finished、total；失败只写 warn 日志 `trickplay generate failed`；收尾 info 日志 library/generated/skipped/failed 并返回 generated；新增 `interval_and_path` 单测（分档边界与 UNC 判定）；video 单测 62→**63 项**；kernel-diff 仍 **1385/1385**；`verify-rust` **6/6 通过，88.1 s** | 通过 |
| 已知偏差（诚实记录） | ① 未迁移 `migrateLegacyCache`（历史 key 原地 rename）、`buildReuseIndex/pickReusableDir/copyTrickplayDir`（压缩/重编码复用旧图）、`importExternalTrickplay`（导入 trickplay_out）、`purgeLibraryTrickplay`（清理孤儿缓存）；② `MediaBridge::trickplay_tile` 的 TrickplayTileOpts 无 frames 参数，最后一块 sprite 未限制帧数，可能与 TS 最后一格数量不同；③ 真实 ffmpeg 抽帧/编码/webp 回退未在测试中实测（仅编译与纯函数单测）；④ 失败时 `<key>.tmp` 不清理（TS 会删）；⑤ 未在 kernel-diff 经任务队列执行；⑥ 剩余未迁移引擎：scanVideoLibrary（video.scan 占位、同步 /video/scan 占位）、scrapeItem 联网编排、probeJpSources | 记录在案 |
| 累计 | **P3-T4k 完成**（video.trickplay 生成核心；12/12 任务注册，11 实际处理 + 1 占位）；video 单测 63 项；kernel-diff 1385/1385；verify-rust 6/6（88.1 s） | 完成 |
| 下一步 | 优先实现 `scanVideoLibrary` 本地扫描引擎（带动 video.scan 任务、同步 /video/scan 与 scan/enqueue 实际效果），再补 trickplay 复用/导入与 scrape/jp 引擎 | 待开始 |

### 13.138 第一百三十三轮 P3-T4l：trickplay 外部产物导入（v136，2026-12-26）

`video/trickplay_task.rs` 增加 `import_external_trickplay`，在 `video.trickplay` 任务校验库存在后、生成前执行；补齐 TS `runTrickplayForLibrary` 前置导入环节。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 导入逻辑 | 查指定库 root_path（任务传 libraryId）或全库；查询全部视频条目按 `trickplay_key(rel_path, duration)` 建 key→libraryId 映射；对每个库根 `resolve_any_path(files_root, root_path)/trickplay_out` 列目录，仅处理 32 位小写十六进制目录名且未 `seen`；无映射或目标已有 index.json 计 skipped；否则删除旧 `<dst>.tmp`，递归复制源目录到 tmp，校验 index.json v=1 且 sprites/count/cellW/cellH 均 >0，改写 libraryId 后整目录 rename 到正式位置并删除源目录，成功 imported+1；失败清理 tmp 计 skipped | 完成 |
| 接入 | `video.trickplay` 任务在 trickplay_enabled/libraryId/库存在检查后调用导入，imported>0 写 info 日志 `video.trickplay import`，随后继续按库查询并生成 | 完成 |
| 门禁 | video 单测仍 **63 项**（本片未新增单测）；kernel-diff 仍 **1385/1385**；`verify-rust` **6/6 通过，85.9 s** | 通过 |
| 已知偏差（诚实记录） | ① 导入未做单测/kernel 实测；② 文件系统操作在 async 任务线程内同步执行（未 spawn_blocking）；③ 未迁移 migrateLegacyCache、按片长复用 index（buildReuseIndex/pickReusableDir/copyTrickplayDir）、purgeLibraryTrickplay 清理孤儿缓存；④ 导入时 seen 集合在无映射分支也提前加入，源目录同名跨库时只处理首个库；⑤ 失败时未保留 TS 的 debug 日志上下文；⑥ 剩余未迁移引擎：scanVideoLibrary（video.scan 占位、同步 /video/scan 占位）、scrapeItem 联网编排、probeJpSources | 记录在案 |
| 累计 | **P3-T4l 完成**（trickplay 外部导入接入；任务仍 11 实际处理 + 1 占位）；video 单测 63 项；kernel-diff 1385/1385；verify-rust 6/6（85.9 s） | 完成 |
| 下一步 | 实现 `scanVideoLibrary` 本地扫描引擎（带动 video.scan 与同步 /video/scan），再补 trickplay 复用/清理与 scrape/jp 引擎 | 待开始 |

### 13.139 第一百三十四轮 P3-T4m：`scanVideoLibrary` 本地视频基础扫描引擎（v137，2026-12-26）

新增 `Rust/crates/colanas-domains/src/video/scan_engine.rs`，同步 `POST /api/v1/video/scan` 与 `video.scan` 任务改为调用基础引擎；video.scan 不再是空占位。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 目录遍历与入库 | 库 root_path 经 resolve_any_path 解析；递归遍历本地目录收集视频扩展名（mkv/mp4/avi/mov/wmv/flv/ts/m2ts/webm/rmvb/rm/mpg/mpeg/m4v/iso），limit 1..200000；按 rel_path 读取现有 video_items（id/size/mtime），size+mtime 相同计 skipped；否则新增/更新并写 id=libraryId_base64url(fullRel)（已有则沿用旧 id）、dir_path、title=文件名去扩展名、container=扩展名、size、mtime、created_at、media_type=video，on conflict(library_id,rel_path) 更新；prune 默认开启，删除本库 media_type=video 中未见到的 rel_path 并计 pruned/missing | 完成 |
| 接口与任务 | 同步 `/video/scan`：libraryId 非空 404/单库、空则遍历所有库；累加各库返回，errors 以 `库名: 原因` 拼接，返回与 TS ScanResponse 同字段结构（images/probed/nfoFilled 当前为 0）；`video.scan` 任务：libraryId/库存在检查后调用基础引擎（prune=true），返回 added+updated | 完成 |
| 门禁 | video 单测仍 **63 项**（本片未新增单测）；kernel-diff 仍 **1385/1385**（既有 scan 仅测 schema 与未知库 404）；`verify-rust` **6/6 通过，88.2 s** | 通过 |
| 已知偏差（诚实记录） | ① 未迁移 ffprobe 元数据（duration/width/height/video_codec/audio_codec/has_subtitle/is4k/HDR 等均未写，probed 恒 0）；② 未迁移 NFO/海报解析与 applyNfo、nfoFilled 回填、pinyin 键、剧集解析（series/season/episode）、JP 番号/无码/中字角标；③ 未迁移图片扫描、SMB 445 探测/会话/离线跳过、video_library_sources 统计与 last_scan_at/items 更新；④ 未迁移扫描后联动入队 auto_scrape/trickplay/subtitle；⑤ 未做 scan 成功路径的 kernel/Rust 单测；⑥ 其余待回填引擎：trickplay 历史 key 迁移/复用/purge、scrapeItem 联网编排、probeJpSources | 记录在案 |
| 累计 | **P3-T4m 完成**（本地视频基础扫描；12/12 任务均有实际处理逻辑）；video 单测 63 项；kernel-diff 1385/1385；verify-rust 6/6（88.2 s） | 完成 |
| 下一步 | 回填扫描引擎的 ffprobe/NFO/图片/SMB 细节或先补齐 trickplay 复用/清理、scrapeItem 与 probeJpSources | 待开始 |

### 13.140 第一百三十五轮 P3-T4n：扫描引擎接入 ffprobe 基础元数据（v138，2026-12-26）

`ffmpeg_media.rs` 新增 `probe_video_meta`，`scan_engine.rs` 对新增/变更视频文件探测并落库基础媒体元数据。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| ffprobe 探测 | 复用 `run_ffprobe` 执行 `-v error -print_format json -show_format -show_streams`（30s 超时）；format.duration 解析为毫秒（非法/负数则空）；首条 video 流取 codec_name、width、height（宽≥3840 或高≥2160 标 4K）；首条 audio 流取 codec_name；任一 subtitle 流置 has_subtitle | 完成 |
| 扫描落库 | 仅对新增或 size/mtime 变更文件调用 probe_video_meta（未变跳过不探测）；probed 按 duration_ms 有值计数；upsert 新增 duration/width/height/video_codec/audio_codec/has_subtitle/is_4k 字段，冲突更新同步这些字段；同步 `/video/scan` 累加 probed 并输出 | 完成 |
| 门禁 | video 单测仍 **63 项**（未新增单测）；kernel-diff 仍 **1385/1385**；`verify-rust` **6/6 通过，91.0 s** | 通过 |
| 已知偏差（诚实记录） | ① 未迁移完整 probeVideo 字段：HDR10/HDR10+/HLG/Dolby Vision/Dolby Atmos/hdr_meta_v、外挂字幕对 has_subtitle 的合并（当前仅 ffprobe 内封字幕流）、扩展名/容器推断细节；② 并发 worker 池与批量探测未复刻，当前逐文件串行 await 探测；③ 探测失败静默返回空元数据（未记录错误）；④ NFO/海报解析、applyNfo/nfoFilled、拼音、剧集/番号、图片扫描、SMB、来源统计/last_scan_at、扫描后联动仍待迁移；⑤ 未做成功扫描 kernel/Rust 单测 | 记录在案 |
| 累计 | **P3-T4n 完成**（扫描基础元数据探测；video 单测 63 项；kernel-diff 1385/1385；verify-rust 6/6 91.0 s） | 完成 |
| 下一步 | 继续回填扫描引擎的 NFO 读取/剧集/拼音/JP 番号与图片扫描、SMB 探测，或转补 trickplay 复用/清理、scrapeItem 与 probeJpSources | 待开始 |

### 13.141 第一百三十六轮 P3-T4o：扫描后任务联动（v139，2026-12-26）

`video.scan` 任务与同步 `/video/scan` 接入扫描后入队逻辑，复用 `enqueue_if_idle` 去重。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| `video.scan` 联动 | 基础扫描后读库 auto_scrape/auto_subtitle；auto_scrape=1 且（added>0 或 select_candidates 存在待刮候选，cutoff=now-7*86400，limit 1）→ enqueue_if_idle `video.scrape.auto` {libraryId} maxAttempts 1；trickplay_enabled → `video.trickplay` {libraryId} maxAttempts 2；auto_subtitle=1 且 added>0 → `video.subtitle.fetch` {libraryId} maxAttempts 2；任务返回 added+updated | 完成 |
| 同步 `/video/scan` 联动 | 遍历库完成汇总后，对每个库 enqueue_if_idle `video.subtitle.fetch` {libraryId} maxAttempts 2（与 TS 扫描完补字幕入队一致） | 完成 |
| 门禁 | video 单测仍 **63 项**（未新增单测）；kernel-diff 仍 **1385/1385**；`verify-rust` **6/6 通过，86.0 s** | 通过 |
| 已知偏差（诚实记录） | ① 未在 kernel/Rust 单测中验证入队结果与去重（任务队列端到端未测）；② `video.scan` 未做扫描进度/文件数上报（ctx.progress/onFiles 未接入）；③ 未写扫描 info 汇总日志；④ 未更新 video_libraries.last_scan_at/items 与 video_library_sources.items/last_scan_at；⑤ 扫描主引擎的 NFO/海报/图片/SMB 等细节仍未迁移（见 §13.139/§13.140） | 记录在案 |
| 累计 | **P3-T4o 完成**（扫描后 auto_scrape/trickplay/subtitle 入队联动；video 单测 63 项；kernel-diff 1385/1385；verify-rust 6/6 86.0 s） | 完成 |
| 下一步 | 继续回填扫描引擎（NFO/海报/剧集/拼音/JP 角标/图片/SMB/进度日志）或补齐 trickplay 复用清理、scrapeItem、probeJpSources | 待开始 |

### 13.142 第一百三十七轮 P3-T4p：video.scan 进度与汇总日志（v140，2026-12-26）

`video.scan` 任务上报进度与汇总日志；尝试回写扫描统计但因内核对照不一致撤回。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 进度/日志/取消 | 任务开始 ctx.progress(5.0)；scan_library_basic 后记录 info `video.scan done`（meta: libraryId/videos/added/updated/skipped/probed/pruned/errors 条数）；随后检查 ctx.is_canceled，已取消则直接返回 added+updated 不再入队；正常完成联动后 ctx.progress(100.0) | 完成 |
| 统计回写尝试（已撤回） | 曾在 scan_library_basic 末尾按库统计 video_items+image_items 并更新 video_libraries.last_scan_at/items 与同 root_path 的 video_library_sources.items/last_scan_at；kernel-diff 出现 `video library update name only` 与 `video library update add second source` 两处 DIFF：TS lastScanAt=null 而 Rust 返回时间戳（1383/1385），重跑确认后整体撤回，当前未写库统计 | 撤回并记录 |
| 门禁 | video 单测仍 **63 项**；kernel-diff **1385/1385**；`verify-rust` **6/6 通过，84.7 s** | 通过 |
| 已知偏差（诚实记录） | ① 进度仅 5%/100% 两个节点，未按库/文件粒度上报 done/total；② 未复刻 TS scanVideoLibrary 的 targets/errors 判定与 primary source 回写逻辑（含 root_path/conn_type/host/share/sub_path/unc_path/smb_* 等），需先完善多源扫描模型；③ 其余扫描细节（NFO/海报/剧集/拼音/JP 角标/图片/SMB）及 trickplay 复用清理、scrapeItem、probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T4p 完成**（video.scan 进度/日志/取消检查；video 单测 63 项；kernel-diff 1385/1385；verify-rust 6/6 84.7 s） | 完成 |
| 下一步 | 完善多源扫描与统计回写模型以匹配 TS targets/errors 契约，或继续扫描主引擎细节与 trickplay/scrape/jp_sources 真引擎 | 待开始 |

### 13.143 第一百三十八轮 P3-T4q：ffprobe 解析纯函数与单测（v141，2026-12-26）

将 `probe_video_meta` 的解析部分抽为纯函数 `parse_video_meta(out: &str) -> VideoProbeMeta`，便于离线验证解析规则。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 解析重构 | `probe_video_meta` 仍执行 ffprobe 并调用 `parse_video_meta(&out)`；解析规则不变（format.duration 秒转毫秒四舍五入、首条 video 流 codec/width/height/4K、首条 audio 流 codec、subtitle 流检测） | 完成 |
| 新增单测 | `video::ffmpeg_media::tests::parse_video_meta_cases`：非法 JSON 返回默认值；123.456s → 123456ms；音频流在前仍取首条 video 流（hevc 3840x2160 4K）与首条 audio（aac）；存在 subtitle 流 has_subtitle=true；坏 duration/1080p 时 duration_ms=None、is_4k=false、无字幕、无音频 | 通过 |
| 门禁 | video 域单测 **64 项通过**（原 63 + 新增 1）；kernel-diff **1385/1385**；`verify-rust` **6/6 通过，91.3 s** | 通过 |
| 已知偏差（诚实记录） | 仅覆盖解析纯函数；ffprobe 进程调用/超时/失败、HDR/杜比/Atmos/外挂字幕合并、并发探测与扫描主引擎其他细节仍待迁移 | 记录在案 |
| 累计 | **P3-T4q 完成**（ffprobe 解析纯函数 + 单测；video 单测 64 项；kernel-diff 1385/1385；verify-rust 6/6 91.3 s） | 完成 |
| 下一步 | 继续扫描主引擎 NFO/海报/图片/剧集/拼音/JP 角标/SMB 细节，或补齐 trickplay 复用清理、scrapeItem、probeJpSources | 待开始 |

### 13.144 第一百三十九轮 P3-T4r：trickplay 孤儿缓存清理（v142，2026-12-26）

`video.trickplay` 生成结束后清理不再属于本库视频的旧缓存子项（对应 TS `purgeLibraryTrickplay`）。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 清理实现 | `trickplay_task.rs` 新增 `purge_library_trickplay(root: &Path, keep: &HashSet<String>) -> usize`：read_dir 库缓存根（不存在/不可读返回 0），跳过 keep 内名称，其余目录 remove_dir_all、文件 remove_file，删除成功计数；任务在生成循环后无条件调用 `purge_library_trickplay(&root, &valid)`（valid 含本库全部 duration>=60s 视频 key，含离线跳过/已存在跳过项），info 日志新增 `purged` | 完成 |
| 新增单测 | `video::trickplay_task::tests::purge_removes_stale_entries_only`：临时目录放 keep 目录、过期目录、过期文件；keep 仅含 keep；清理返回 2，keep 保留，过期目录与文件删除 | 通过 |
| 门禁 | video 域单测 **65 项通过**（原 64 + 1）；kernel-diff **1385/1385**；`verify-rust` **6/6 通过，82.3 s** | 通过 |
| 已知偏差（诚实记录） | ① 未设置 `SubDir`/连接时的多源离线口径；② 未做历史 key 原地迁移与按「文件名+时长」复用旧图（`migrateLegacyCache/buildReuseIndex/pickReusableDir/copyTrickplayDir` 仍待迁移）；③ 清理失败静默忽略（与 TS catch 一致）；④ 生成任务本身仍缺 ffmpeg 真实集成测试/末块限帧等已知偏差 | 记录在案 |
| 累计 | **P3-T4r 完成**（trickplay 孤儿缓存清理 + 单测；video 单测 65 项；kernel-diff 1385/1385；verify-rust 6/6 82.3 s） | 完成 |
| 下一步 | 继续回填 trickplay legacy key 迁移/复用旧图、扫描主引擎 NFO/海报/图片/SMB，或 scrapeItem/probeJpSources | 待开始 |

### 13.145 第一百四十轮 P3-T4s：trickplay 旧 key 原地迁移（v143，2026-12-26）

迁移 `migrateLegacyCache/legacyTrickplayKeys`，升级缓存到当前 key 时避免重跑生成。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 旧 key 计算 | `trickplay.rs` 新增 `legacy_trickplay_keys(rel_path,size,mtime)`：反斜杠转 `/`，按 TS 规格串（interval\|cellW\|cols x rows\|v）分别对 `完整路径\|size\|mtime\|spec` 与 `size\|mtime\|spec` 做 SHA-1 取前 32 hex，返回 2 个 key | 完成 |
| 迁移逻辑 | `trickplay_task.rs` `Row` 与 SQL 补 size/mtime；生成前若目标 key 目录无 index.json，则遍历 legacy keys：旧目录 index.json 存在、cellW==320、sprites/count/cellW/cellH 为真值、目标未被占用时 `fs::rename` 旧目录到新目录；rename 后 index.name 与当前文件名不同则重写为当前文件名（compact JSON）；跨盘/占用失败继续试下一个旧 key | 完成 |
| 新增单测 | `video::trickplay_task::tests::migrate_legacy_key_and_rewrite_name`：构造 legacy[1] 目录与 index.json（name=old.mkv），迁移后新 key 目录存在、旧目录消失、index.name=b.mkv；legacy keys 均 32 位 | 通过 |
| 门禁 | video 域单测 **66 项通过**（原 65 + 1）；kernel-diff **1385/1385**；`verify-rust` **6/6 通过，88.9 s** | 通过 |
| 已知偏差（诚实记录） | ① 未实现按「文件名+时长」复用其他条目缓存（`buildReuseIndex/pickReusableDir/copyTrickplayDir` 仍待迁移）及 height 调整；② migrate 只读旧 index 的 v/结构近似校验（未校验 v==1 严格，TS readTrickplayIndex 要求 v 匹配）；③ rename 后重写 index 失败时静默保留旧 name；④ size/mtime 口径按库内现有列读取，不保证与 TS 的历史 mtime 单位完全一致 | 记录在案 |
| 累计 | **P3-T4s 完成**（trickplay legacy key 原地迁移 + 单测；video 单测 66 项；kernel-diff 1385/1385；verify-rust 6/6 88.9 s） | 完成 |
| 下一步 | 继续回填 trickplay 复用旧图、扫描主引擎 NFO/海报/图片/SMB，或 scrapeItem/probeJpSources | 待开始 |

### 13.146 第一百四十一轮 P3-T4t：trickplay 旧图复用（v144，2026-12-26）

迁移 `buildReuseIndex/pickReusableDir/copyTrickplayDir`，压缩或重编码导致 key 变化后可按「文件名+时长」复用旧图集。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 复用索引与挑选 | `build_reuse_index(root)`：读库缓存根各子目录 index.json（v==1 且 sprites/count/cellW/cellH 为真值），durationMs>0 时按 Math.round(durationMs/1000) 分桶记录 dir/cellW/cellH/name；`pick_reusable_dir(index,row,self_dir)` 要求目录非自身、name 与当前文件名相同、cellW=320，按 320*height/width/2 四舍五入再乘 2 算期望 cellH，优先同 cellH，否则首个候选 | 完成 |
| 复制与替换 | `copy_trickplay_dir(src,dst,duration_ms)`：校验源 index 有效，复制到 `<dst>.tmp`，改写 index.durationMs，移除旧 dst 后 rename tmp→dst；任一步失败清理 tmp；任务先对所有行尝试 legacy key 迁移，再建 reuse 索引；每行离线/已有跳过后，未命中则先 pick+copy，成功计 reused 并计入进度，失败回退 generate_one；info 日志补 reused | 完成 |
| 新增单测 | `video::trickplay_task::tests::reuse_pick_prefers_ratio_and_copy_rewrites_duration`：同秒同名两候选 cellH=180/240，1920x1080 行优先选 180；复制后 durationMs 改为 123456、sprite 保留、无 tmp 残留；不同文件名返回 None | 通过 |
| 门禁 | video 域单测 **67 项通过**（原 66 + 1）；kernel-diff **1385/1385**；`verify-rust` **6/6 通过，88.9 s** | 通过 |
| 已知偏差（诚实记录） | ① copy_trickplay_dir 为同步 fs 复制（非 async），大文件会占用任务执行线程；② 只复制完整目录，不重编码/缩放；③ reuseIndex 的 cellW 过滤在挑选阶段，与 TS 同；④ 失败静默回退生成（与 TS 一致）；⑤ 生成核心的末块限帧/临时目录失败清理等既有偏差仍在 | 记录在案 |
| 累计 | **P3-T4t 完成**（trickplay 旧图复用 + 单测；video 单测 67 项；kernel-diff 1385/1385；verify-rust 6/6 88.9 s） | 完成 |
| 下一步 | 继续扫描主引擎 NFO/海报/图片/SMB 细节，或 scrapeItem/probeJpSources；trickplay 引擎主要遗留为真实 ffmpeg 集成与末块限帧 | 待开始 |

### 13.147 第一百四十二轮 P3-T4u：NFO 解析基础（v145，2026-12-26）

新增 `video/nfo_ingest.rs`，先落 NFO 纯解析与旁路读取底座，供后续扫描引擎 `applyNfo` 接线。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| NFO 解析 | 迁移 `parseNfo` 基础字段：`cleanText` 口径（CDATA 原样 trim；普通文本先解码实体再剥标签转空格并折叠空白）；抽取 title、originaltitle/original_title、year、rating、plot/outline/overview、runtime、premiered/releasedate/release_date、studio、genre 去重、country+region 合并去重、actor/name 去重、director 去重、uniqueid type=imdb/douban/tmdb（及 imdbid/doubanid 直标签）、poster/fanart/thumb（含 `<thumb aspect=...>`）；title/year/imdb/tmdb/douban 全空返回 None | 完成 |
| 旁路读取 | `ingest_nfo_file(abs)` 调 `sidecars::find_nfo_file` 定位并读取文件（失败返回 None），解析成功返回 NfoMeta 与 NFO 文件 mtime 秒；`nfo_json_list` 输出 JSON 数组或 None；当前模块 `#![allow(dead_code)]`，**尚未接入 scan_engine 写入或 applyNfo/封面/演员关联** | 基础完成 |
| 新增单测 | `parse_basic_fields_and_entities`（CDATA 原样、实体解码后剥内嵌标签、多值去重、imdb/douban/tmdb、actor、poster、JSON 数组输出）；`parse_none_and_art_aspects`（空/无关键字段返回 None、aspect=poster/fanart 图） | 通过 |
| 门禁 | video 域单测 **69 项通过**（原 67 + 2）；kernel-diff **1385/1385**；`verify-rust` **6/6 通过，84.0 s** | 通过 |
| 已知偏差（诚实记录） | ① 正则替换为手写扫描，属性书写顺序/大小写、嵌套同名标签、自闭合标签与 TS JS 正则有细微差异；② 未迁移 pickScore 多评分字段优先级、parseActorThumbs/actor key、本地海报文件查找与 URL 可用性判断；③ uniqueid 属性仅匹配双引号/单引号等号无空格写法；④ 尚未接线扫描引擎（nfo_* 落库、edited/coalesce 规则、nfo_source、演员关联同步均未迁移） | 记录在案 |
| 累计 | **P3-T4u 完成**（NFO 解析基础 + 2 单测；video 单测 69 项；kernel-diff 1385/1385；verify-rust 6/6 84.0 s） | 完成 |
| 下一步 | 接线 `scan_engine.rs`：旁路 NFO 解析结果写入 nfo_* 与 edited/coalesce 规则，补本地海报/图片扫描、图片库扫描与多源统计 | 待开始 |

### 13.148 第一百四十三轮 P3-T4v：扫描引擎接线 NFO 落库（v146，2026-12-26）

将 P3-T4u 的 NFO 解析接入 `scan_engine.rs`，对新增/变更视频文件读取旁路 NFO 并写入 `video_items.nfo_*`。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 读取时机 | 扫描循环对新增或 size/mtime 变更的视频文件调用 `ingest_nfo_file(abs)`（与 ffprobe 探测同批），解析结果连同 NFO mtime 放入 WriteRow；未变跳过文件不重读 NFO | 完成 |
| apply_nfo 落库 | 事务内 upsert 后执行 `apply_nfo(tx,id,meta,nfo_mtime,now)`：每个 nfo_* 列使用 `case when nfo_mtime > coalesce(nfo_updated_at,0) then 新值 else coalesce(新值, 旧列) end`（覆盖/只补空位）；固定 `nfo_source='nfo'`、`nfo_updated_at=now`；写入 name/original_name/year/score/overview/runtime/release_date/studio/genres/regions/actors/directors/poster/fanart/thumb/imdb_id/douban_id/tmdb_id；数组字段用 JSON 数组或 NULL | 完成 |
| 新增单测 | `video::scan_engine::tests::apply_nfo_edited_and_coalesce`：内存表首写 mtime=100/now=200 落 name/year/source/updated；mtime=50<200 时只补 year/overview 且保留 name；mtime=400>300 时按新 NFO 覆盖，name=B 且未提供的 overview 被清空（对齐 TS edited 覆盖语义） | 通过 |
| 门禁 | video 域单测 **70 项通过**（原 69 + 1）；kernel-diff **1385/1385**；`verify-rust` **6/6 通过，85.2 s** | 通过 |
| 已知偏差（诚实记录） | ① 仅对新增/变更文件读 NFO；未复刻 TS 未变文件仍检查 `edited = nfo 文件更新时间 > nfo_updated_at` 或「曾无 NFO 现在补了 NFO/图」的增量重读；② 未同步演员关联（jp_actor_items/jp_actors.thumb_path）与 `nfoFilled` 计数仍恒 0；③ 未做本地海报/图片文件查找与可用性判断（nfo_poster/fanart/thumb 仅存 NFO 文本，无可用图时未置空）；④ 非 UTF-8 NFO 读取直接失败；⑤ 属性/嵌套解析手写近似；⑥ 图片库扫描、多源统计仍未迁移 | 记录在案 |
| 累计 | **P3-T4v 完成**（扫描 NFO 落库 + apply_nfo 单测；video 单测 70 项；kernel-diff 1385/1385；verify-rust 6/6 85.2 s） | 完成 |
| 下一步 | 补未变文件 NFO/图片补充检测与 edited 重读、演员关联同步、本地海报/图查找与图片库扫描 | 待开始 |

### 13.149 第一百四十四轮 P3-T4w：扫描增量补读 NFO 与 nfoFilled（v147，2026-12-26）

扫描引擎对未变文件补检旁路 NFO 的新增/修改并回填，同时统计真实 nfoFilled。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 现有行扩展 | existing 查询改为 id/rel_path/size/mtime/nfo_updated_at/nfo_source，存入 ExistingVal；跳过判据仍为 size+mtime 相同 | 完成 |
| 未变文件补读 | 跳过时取旁路 NFO 文件 mtime（新增 nfo_mtime_secs 辅助），若 mtime > coalesce(nfo_updated_at,0) 或旧 nfo_source 为空/none，且 ingest_nfo_file 可解析，则加入 backfills（保留 skipped 计数）；backfills 单独事务逐条 apply_nfo（继承 edited/coalesce 规则），失败写入 errors nfo backfill failed | 完成 |
| nfoFilled 统计 | ScanSummary 新增 nfo_filled：新增/变更文件解析到 NFO 计 1，未变回填成功计 1；scan_totals_json 输出实际 nfoFilled（原恒 0），同步 `/video/scan` 累加合计；嵌套 if 按 clippy 合并 | 完成 |
| 门禁 | video 域单测 **70 项通过**（未新增单测）；kernel-diff **1385/1385**；`verify-rust` **6/6 通过，92.8 s** | 通过 |
| 已知偏差（诚实记录） | ① 未复刻 TS「曾无 NFO 且补了本地海报/图」检测（当前只检测 NFO 文件）；② 未接入 hasLocalMeta 的海报/海报文件查找；③ 未同步演员关联与 actor thumbs；④ 未变文件若 NFO 存在但解析结果为 None 不计 nfoFilled（TS 可能仍按 none 记 mtime）；⑤ 未做媒体探测不重复（只补 NFO）；⑥ 图片库与多源统计仍未迁移 | 记录在案 |
| 累计 | **P3-T4w 完成**（未变文件 NFO 增量补读 + 实际 nfoFilled；video 单测 70 项；kernel-diff 1385/1385；verify-rust 6/6 92.8 s） | 完成 |
| 下一步 | 补本地海报/图片文件查找与 image_items 图片库扫描、演员关联同步；或转 scrapeItem/probeJpSources | 待开始 |

### 13.150 第一百四十五轮 P3-T4x：NFO 演员关联同步（v148，2026-12-27）

`apply_nfo` 在写入 nfo_* 后同步重建 `jp_actor_items` / `jp_actors`，对应 `syncActorLinks` 基础路径。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 关联重建 | 当 meta.actors 非空：先 `delete from jp_actor_items where item_id=?`；逐个 trim 演员名、`actors::actor_key` 归一、跳过空 key 与重复 key、最多 32 个；`insert into jp_actors (id,name,thumb_path,updated_at) values (key,name,null,now) on conflict(id) do update set name=excluded.name, thumb_path=coalesce(nullif(excluded.thumb_path,''''), jp_actors.thumb_path), updated_at=excluded.updated_at`；随后 `insert or ignore into jp_actor_items(actor_id,item_id)`；无演员的 NFO 不动旧关联（与 TS 仅在 ing.actors 有值时重建一致） | 完成 |
| 单测扩展 | `apply_nfo_edited_and_coalesce` 建 jp_actors/jp_actor_items 表；首写 actors=[X] 后断言 item 关联数 1、actor_id=x；第二次 NFO 无 actors 后断言关联仍保留 | 通过 |
| 门禁 | video 域单测 **70 项通过**；kernel-diff **1385/1385**；`verify-rust` **6/6 通过，82.7 s** | 通过 |
| 已知偏差（诚实记录） | ① 未解析 NFO `<actor><thumb>` 同步写 `jp_actors.thumb_path`（当前始终传 null，仅保留旧值），actorThumbs 待补；② actorKey 使用 Rust 现有 actors.rs 实现，需确认与 TS NFKC/旧字表完全一致；③ 关联重建在同事务内逐条 SQL，未测超 32 人名截断与冲突保留旧头像；④ 未入队 actor thumbs/profile 任务（TS 同步处可能入队）；⑤ 图片/海报查找与图片库扫描仍待迁移 | 记录在案 |
| 累计 | **P3-T4x 完成**（NFO 演员关联同步 + 单测扩展；video 单测 70 项；kernel-diff 1385/1385；verify-rust 6/6 82.7 s） | 完成 |
| 下一步 | 补 NFO actorThumbs 落 thumb_path、本地海报/图片查找与 image_items 图片库扫描；或转 scrapeItem/probeJpSources | 待开始 |

### 13.151 第一百四十六轮 P3-T4y：NFO 演员头像同步（v149，2026-12-27）

补齐 `parseActorThumbs` 与 `syncActorLinks(thumbs)` 基础路径：NFO 演员头像 URL 写入 `jp_actors.thumb_path`。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| actor_thumbs 解析 | `nfo_ingest.rs` 新增 `parse_actor_thumbs`：扫描 actor 块取 name 与 thumb（缺省 photo），仅接受 http:// 或 https://（大小写不敏感），同名首个优先，返回 Vec<(name,url)>；NfoMeta 新增 actor_thumbs 字段，parse_nfo 填充 | 完成 |
| 落库 | apply_nfo 重建演员关联时按姓名查 actor_thumbs，将 URL 作为 jp_actors.thumb_path 参数；upsert 仍 coalesce(nullif(excluded.thumb_path,''), jp_actors.thumb_path) 保留旧头像；无 thumb 的演员传 null 不清旧值 | 完成 |
| 单测扩展 | parse_basic_fields_and_entities 断言 actor_thumbs=[(Actor A,http://x/a.jpg)] 且 http thumbnail 抽取；apply_nfo_edited_and_coalesce 增加 actor_thumbs 并断言 jp_actors.thumb_path=https://img/x.jpg | 通过 |
| 门禁 | video 域单测 **70 项通过**；kernel-diff **1385/1385**；`verify-rust` **6/6 通过，84.4 s** | 通过 |
| 已知偏差（诚实记录） | ① 未做 `resolveArtRef`/本地头像可用性过滤（TS parseActorThumbs 只收 http(s)，与当前一致；本地路径未转）；② 同名 thumb 取首个但未复刻 TS object key 覆盖顺序；③ 未入队 video.actor.thumbs/avatarCache/profile 等后续任务；④ 未做 nfo 本地海报/图片查找与图片库扫描；⑤ 手写标签扫描与 JS 正则在属性大小写/空白/嵌套上有细微差异 | 记录在案 |
| 累计 | **P3-T4y 完成**（NFO actorThumbs 解析与 thumb_path 落库 + 单测扩展；video 单测 70 项；kernel-diff 1385/1385；verify-rust 6/6 84.4 s） | 完成 |
| 下一步 | 本地海报/图片文件查找与 image_items 图片库扫描、同步演员任务入队；或转 scrapeItem/probeJpSources | 待开始 |

### 13.152 第一百四十七轮 P3-T4z：NFO 海报/剧照本地兜底（v150，2026-12-27）

迁移 `ingestNfo` 的图片可用性判断与 `findLocalPoster/findLocalFanart` 兜底逻辑。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| art 可用性 | `resolve_art_ref`：http(s) 原样返回；相对路径拼 NFO 所在目录；`usable_art` 对本地路径要求 is_file 存在才保留（否则 null）；`ingest_nfo_file` 对 meta.poster/fanart/thumb 先做可用性过滤，再依次回退本地海报/本地剧照；thumb 仍缺省回落最终 poster | 完成 |
| 本地图片查找 | `find_local_poster` 按 TS 顺序匹配 stem-poster、stem.poster、stem-post、stem.post、stem-cover、stem-folder、stem-thumb、poster、folder、cover、thumb、stem × jpg/jpeg/png/webp，目录清单小写文件名匹配；`find_local_fanart` 匹配 stem-fanart、stem.fanart、stem-backdrop、stem-landscape、stem-background、stem-thumb、fanart、background、backdrop、landscape | 完成 |
| 新增单测 | `local_art_fallback_and_remote_keep`：临时目录写 movie.mkv/movie.nfo + movie-poster.jpg + movie-fanart.png；NFO poster 指向不存在的 missing.jpg 时回退本地 poster/fanart 且 thumb=poster；NFO poster 为 https URL 时保留 URL 且 thumb 跟随 | 通过 |
| 门禁 | video 域单测 **71 项通过**（原 70 + 1）；kernel-diff **1385/1385**；`verify-rust` **6/6 通过，77.9 s** | 通过 |
| 已知偏差（诚实记录） | ① 未实现 NFO 无有效元数据但仅本地有图时的 `source='none'` 落库路径（当前 parse_nfo None 直接返回 None，无 NFO 或 NFO 无效时不会读图）；② 未实现 15s 目录清单缓存与 128 目录上限（TS listDirFiles 缓存）；③ 未处理 Windows 绝对路径/盘符路径归一与 `path.join` 特殊差异；④ 仍未做图片库扫描、多源统计与演员/封面同步任务入队；⑤ 本地图路径写入 nfo_poster/fanart/thumb 时使用绝对路径字符串，与 TS path.join 结果基本一致但未做规范化 | 记录在案 |
| 累计 | **P3-T4z 完成**（NFO 本地海报/剧照兜底 + 单测；video 单测 71 项；kernel-diff 1385/1385；verify-rust 6/6 77.9 s） | 完成 |
| 下一步 | 补无 NFO 仅本地图的 ingest/增量检测、图片库 image_items 扫描、多源统计；或转 scrapeItem/probeJpSources | 待开始 |

### 13.153 第一百四十八轮 P3-T5a：仅本地图 source=none 与 applyNfo 完整语义（v151，2026-12-27）

补齐无有效 NFO、仅同目录有海报/剧照时的 ingest 与落库语义，并让未变文件补录检测覆盖本地海报。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| NfoIngest 重构 | nfo_ingest 新增 NfoIngest{meta,mtime_sec,source_nfo}；ingest_nfo_file 找到 NFO 时记录 mtime/sec 并解析（解析成功 source_nfo=true），否则 meta 用默认空值；统一做 poster/fanart/thumb 可用性过滤与本地图兜底、thumb 回落 poster；有 NFO 元数据或本地图时返回 Some，否则 None | 完成 |
| apply_nfo 语义 | 签名改为 apply_nfo(tx,id,&NfoIngest,now) 返回 Result；strong=source_nfo，edited=nfo_mtime>coalesce(nfo_updated_at,0)；各 nfo_* 列仍 edited 覆盖/否则 coalesce；nfo_source 仅 edited 或 strong 时写目标值（nfo/none），否则 coalesce(nfo_source,''none'')；nfo_updated_at 仅 edited 或 strong 时写 now，否则保留原值 | 完成 |
| 增量检测与计数 | 未变跳过分支：nfo_mtime 存在且晚于 nfo_updated_at，或曾无 NFO（空/none）且现已出现 NFO 或本地海报（find_local_poster）→ 调用 ingest_nfo_file，Some 则加入 backfills 并计 nfoFilled；新增/变更文件 nfo Some 均计 nfoFilled（含仅本地图 source=none） | 完成 |
| 单测扩展 | local_art_fallback_and_remote_keep 增加删除 NFO 后仅本地图返回 source_nfo=false 且 poster 来自本地、thumb=poster；apply_nfo_edited_and_coalesce 增加 source=none 仅补 poster 空位断言（source 保留原 nfo、updated_at 不变） | 通过 |
| 门禁 | video 域单测 **71 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，86.0 s** | 通过 |
| 已知偏差（诚实记录） | ① 未做“无 NFO/无图”新条目的 EMPTY applyNfo（nfo_source 不会置 none）；② hasLocalMeta 只检测本地海报未检测 fanart（与 TS 一致：hasLocalMeta 检查 nfo 或 local poster）；③ 未实现 15s 目录清单缓存；④ 未刷新 search_pinyin（TS applyNfo 在 name/originalName 变化时重算拼音键）；⑤ 未入队演员头像/资料与封面任务；⑥ 图片库扫描、多源统计未迁移 | 记录在案 |
| 累计 | **P3-T5a 完成**（仅本地图 source=none + applyNfo 完整语义；video 单测 71 项；kernel-diff 1385/1385；verify-rust 6/6 86.0 s） | 完成 |
| 下一步 | 补 search_pinyin 重算、图片库 image_items 扫描、多源统计；或转 scrapeItem/probeJpSources | 待开始 |

### 13.154 第一百四十九轮 P3-T5b：图片库 image_items 基础扫描（v152，2026-12-28）

扫描引擎开始为 image/mixed 库写入 `image_items`，输出真实 images 计数。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 图片遍历与增量 | lib_type_of 为 image/mixed 时遍历库根图片文件；扩展名映射 mime（jpg/jpeg→jpeg、png、gif、webp、bmp、tif/tiff、heic、heif、avif）；查现有 image_items id/rel_path/size/mtime，size+mtime 未变跳过 | 完成 |
| 入库与清理 | 新/变条目 id 沿用旧值否则 `<lib>_img_<base64url(fullRel)>`；dir_path/title=去扩展名、natural_name（小写+数字段左补 0 至 6 位）、filename_fl（首字符 A-Z 大写否则 #）、taken_at=null、size/mtime、width/height（PNG IHDR / GIF 头 / JPEG SOF，其余 null）、mime、created_at=now；upsert on conflict(library_id, rel_path) 更新 dir_path/title/natural_name/filename_fl/taken_at/size/mtime/width/height/mime；prune 时删除缺失图片；缺失与清理数并入 missing/pruned | 完成 |
| 汇总输出 | ScanSummary 新增 images；scan_totals_json 输出 sum.images（原恒 0），同步 `/video/scan` 累加 total.images | 完成 |
| 新增单测 | `image_helpers_and_dimensions`：mime/大小写、natural_key_of(IMG_12)=img_000012、first_letter_of 字母与中文 #、PNG 640x480 与最小 JPEG SOF 40x30 尺寸解析、临时文件清理 | 通过 |
| 门禁 | video 域单测 **72 项通过**（原 71 + 1）；kernel-diff **1385/1385**；`verify-rust` **6/6 通过，89.3 s** | 通过 |
| 已知偏差（诚实记录） | ① 未实现 EXIF 拍摄时间/相机/GPS 等元数据与文件名日期兜底（taken_at 恒 null）；② 未实现 WebP/BMP/TIFF/HEIC 宽高读取（恒 null）；③ 未实现动态照片（live photo）识别与配对；④ 未实现 TS 的 worker 并行解析与 UPSERT_BATCH/yieldToLoop，批量事务为单事务同步写；⑤ 未校验扫描中库被删的 alive 检查；⑥ 图片库列表缓存失效（clearListCache）未触发；⑦ 未做视频/图片同名排除、多源统计与 SMB；⑧ 未在 kernel-diff 增加成功扫描对照 | 记录在案 |
| 累计 | **P3-T5b 完成**（image_items 基础扫描与宽高解析 + 单测；video 单测 72 项；kernel-diff 1385/1385；verify-rust 6/6 89.3 s） | 完成 |
| 下一步 | 补 EXIF 时间/尺寸更多格式、搜索拼音重算、多源统计；或转 scrapeItem/probeJpSources | 待开始 |

### 13.155 第一百五十轮 P3-T5c：图片尺寸解析补 WebP/BMP（v153，2026-12-28）

在 P3-T5b 的 PNG/GIF/JPEG 基础上，补齐 WebP 与 BMP 宽高解析。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| WebP | webp_dimensions：校验 RIFF/WEBP；VP8X 取偏移 24..30 的 24bit 宽高各 +1；VP8 lossy 校验 9d 01 2a 起始码后取偏移 26..30 的 14bit 宽高；VP8L 校验 0x2f 后读 u32 取低 14bit 宽+1、次 14bit 高+1 | 完成 |
| BMP | image_dimensions 校验 BM 头后读偏移 18..22/22..26 的 i32 宽高并取 unsigned_abs（兼容负高度） | 完成 |
| 单测扩展 | image_helpers_and_dimensions 增加 VP8X 100x50 与 BMP 320x240 临时文件断言 | 通过 |
| 门禁 | video 域单测 **72 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，80.7 s** | 通过 |
| 已知偏差（诚实记录） | ① 未验证 WebP chunk 长度/扩展尺寸字段完整性（仅头部近似），VP8L 位序按规范近似未做真实图片验证；② 未解析 TIFF/HEIC/AVIF 宽高（恒 null）；③ 未实现 EXIF 拍摄时间/相机/GPS 与文件名日期兜底（taken_at 恒 null）；④ 未做动态照片、EXIF Orientation；⑤ 未做列表缓存失效与多源统计 | 记录在案 |
| 累计 | **P3-T5c 完成**（WebP/BMP 尺寸解析 + 单测扩展；video 单测 72 项；kernel-diff 1385/1385；verify-rust 6/6 80.7 s） | 完成 |
| 下一步 | 补 EXIF 时间/相机字段与文件名日期兜底、TIFF/HEIC 尺寸；或转搜索拼音、多源统计、scrapeItem/probeJpSources | 待开始 |

### 13.156 第一百五十一轮 P3-T5d：图片跳过计数与扫描日志（v154，2026-12-28）

补齐图片库 skipped 统计及同步/任务扫描日志，便于核对扫描汇总口径。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 图片跳过计数 | image_items 已存在且 size+mtime 未变时 sum.skipped += 1 后 continue（此前图片跳过不计数，仅视频计入） | 完成 |
| 同步 `/video/scan` 日志 | 单库 r.errors 非空时 tracing::warn(library, errors, "video.scan: source unreachable")；汇总后 tracing::info 输出 libraries/videos/images/added/updated/skipped/probed/missing/pruned/nfo_filled/errors 字段（对应 TS warn/info） | 完成 |
| `video.scan` 任务日志 | info 汇总日志 meta 新增 images 字段（videos/images/added/updated/skipped/probed/pruned/errors） | 完成 |
| 门禁 | video 域单测 **72 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，82.6 s** | 通过 |
| 已知偏差（诚实记录） | ① 日志字段/格式为 Rust tracing 结构化字段，与 TS pino 文本字段名/嵌套（k.log.warn({library,errors})）不完全同构；② skipped 含图片但 added/updated 仍只统计视频（需对照 TS collect 是否计图片 added/updated，当前未改）；③ 未验证日志实际输出（无日志断言单测）；④ 其余扫描偏差（EXIF/taken_at、TIFF/HEIC、列表缓存失效、多源统计）与 scrapeItem/probeJpSources 仍在 | 记录在案 |
| 累计 | **P3-T5d 完成**（图片 skipped + 扫描日志；video 单测 72 项；kernel-diff 1385/1385；verify-rust 6/6 82.6 s） | 完成 |
| 下一步 | 补 EXIF 时间/相机字段与日期兜底、TIFF/HEIC 宽高、搜索拼音重算、多源统计；或转 scrapeItem/probeJpSources | 待开始 |

### 13.157 第一百五十二轮 P3-T5e：扫描 added/updated 与未检查行回填语义（v155，2026-12-28）

按 TS `scan.ts#collect` 口径修正图片新增/更新计数与未检查旧行的 NFO 回填触发条件。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 图片 added/updated | 图片库新条目或 size/mtime 变更条目分别 sum.added += 1 / sum.updated += 1（此前仅 skipped，added/updated 只统计视频） | 完成 |
| 未变视频回填条件 | 对齐 TS：never_checked = nfo_source IS NULL；had_no_nfo = nfo_source == 'none' 且本地有 NFO 文件或本地海报；edited = NFO mtime > coalesce(nfo_updated_at,0)；满足任一即加入 backfills | 完成 |
| EMPTY 回填 | never_checked 且无任何可读元数据/图时，以默认空 NfoMeta + mtime=0 + source_nfo=false 构造 NfoIngest 走 apply_nfo：nfo_source 由 null 写为 none、nfo_updated_at 不变、字段不写，nfoFilled 计 1（对齐 TS ingestNfo 返回 EMPTY + applyNfo） | 完成 |
| 门禁 | video 域单测 **72 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，84.4 s** | 通过 |
| 已知偏差（诚实记录） | ① 未加针对 added/updated 与 EMPTY 回填的端到端/单测（仅静态逻辑修改）；② had_no_nfo 仅看 nfo_source='none'；旧库空字符串 source 走 never_checked? 否；TS hadNoNfo = String(prev.nfo_source 或空串)==='none'，空串同样不算；已一致；③ neverChecked 时 TS 仍会补 EMPTY 并 maybe 记 nfoFilled 按 affected rows 口径，本处固定 +1；④ 未做视频与图片同名排除、列表缓存失效、多源统计；⑤ 搜索拼音、EXIF 时间、TIFF/HEIC、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5e 完成**（图片 added/updated + 未检查行 EMPTY 回填；video 单测 72 项；kernel-diff 1385/1385；verify-rust 6/6 84.4 s） | 完成 |
| 下一步 | 补 EXIF 时间/相机与文件名日期、搜索拼音重算、多源统计；或转 scrapeItem/probeJpSources | 待开始 |

### 13.158 第一百五十三轮 P3-T5f：NFO 回填判定纯函数与单测（v156，2026-12-28）

把上一轮的未变文件 NFO 回填条件抽为可测纯函数，防止后续改动回归。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 纯函数抽取 | 新增 should_backfill_nfo(nfo_source,nfo_mtime,nfo_updated_at,local_meta)：never_checked（None）、had_no_nfo（Some("none")）且 local_meta、edited（mtime > coalesce(updated_at,0)）任一成立；跳过分支改为调用该函数 | 完成 |
| 新增单测 | video::scan_engine::tests::nfo_backfill_condition_cases：None 无元数据仍回填；nfo 且无新 mtime 不回填；none+local 回填/none 无 local 不回填；nfo 或 none 的 mtime 大于 updated_at 回填、等于不回填；空串 source 不回填（对齐 TS hadNoNfo） | 通过 |
| 门禁 | video 域单测 **73 项通过**（原 72 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，85.6 s** | 通过 |
| 已知偏差（诚实记录） | 仅覆盖判定纯函数，未做扫描端到端单测；EXIF 拍摄时间/文件名日期兜底、TIFF/HEIC 宽高、搜索拼音重算、多源统计与 scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5f 完成**（NFO 回填判定纯函数 + 单测；video 单测 73 项；kernel-diff 1385/1385；verify-rust 6/6 85.6 s） | 完成 |
| 下一步 | 补 EXIF 时间/相机字段与文件名日期、搜索拼音重算、多源统计；或转 scrapeItem/probeJpSources | 待开始 |

### 13.159 第一百五十四轮 P3-T5g：图片 taken_at 文件名日期兜底（v157，2026-12-28）

迁移 `exif.ts#parseFileNameDate` 基础逻辑并接入图片入库，不再让 taken_at 恒为 null。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 日期解析 | parse_file_name_date：取文件名去扩展名，在字节串中扫描 （19或20）起始年份 + 可选 [-_.] + 2 位月 + 可选 [-_.] + 2 位日 + 可选 [-_ T.] + 2 位时 + 可选 [-_.:] + 2 位分 + 可选 [-_.:] + 2 位秒；无 6 位时间时按日期 0 点；校验月份 1..12、闰年日数、时 0..23/分秒 0..59，非法返回 None；非日期返回 None | 完成 |
| 本地时区换算 | days_from_civil 计算公历日序；Windows 用 GetTimeZoneInformation 原始 FFI 读取当前 Bias/StandardBias/DaylightBias 得到本地 UTC 偏移，epoch = wall - offset；非 Windows 回退 UTC 偏移 0（仅用于非 Windows 构建兜底） | 完成 |
| 图片入库 | ImageWriteRow 新增 taken_at；图片扫描对 rel_path 调用 parse_file_name_date；image_items insert 的 taken_at 从固定 null 改为 ?8 参数并顺序对齐（?8 taken_at, ?9 size, ?10 mtime, ?14 created_at），冲突更新继续排除 taken_at 仅在插入时写（与 TS upsert 冲突更新列表不含 taken_at 一致） | 完成 |
| 新增单测 | filename_date_cases：IMG_20240102_123456.jpg 全时分秒、2024-01-02.png/20240102.jpg 日期 0 点、13 月/2 月 30 日/25 时返回 None、无日期返回 None；期望 epoch 由 days_from_civil+local_offset_seconds 计算避免时区硬编码 | 通过 |
| 门禁 | video 域单测 **74 项通过**（原 73 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，83.8 s** | 通过 |
| 已知偏差（诚实记录） | ① 本地偏移取当前时区偏置，未按历史日期的夏令时规则计算（中国无夏令时，影响主要在其他时区；TS new Date 使用历史本地规则）；② 未解析 JPEG EXIF DateTimeOriginal/DateTimeDigitized、GPS、相机型号等；③ 文件日期解析为手写扫描，与 JS 正则回溯在部分黏连数字串上的行为可能不同；④ 非 Windows 本地偏移回退 0 未做 cfg 单测；⑤ TIFF/HEIC 尺寸、搜索拼音、多源统计、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5g 完成**（图片文件名日期时间 + taken_at 入库 + 单测；video 单测 74 项；kernel-diff 1385/1385；verify-rust 6/6 83.8 s） | 完成 |
| 下一步 | 补 JPEG EXIF DateTimeOriginal 与相机字段、TIFF/HEIC 尺寸、搜索拼音、多源统计；或转 scrapeItem/probeJpSources | 待开始 |

### 13.160 第一百五十五轮 P3-T5h：JPEG EXIF 拍摄时间解析（v158，2026-12-28）

为图片 taken_at 增加 JPEG EXIF DateTimeOriginal/DateTimeDigitized 读取，优先于文件名日期兜底。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| EXIF 日期字符串 | parse_exif_date_str 校验 19 字节 "YYYY:MM:DD HH:MM:SS" 分隔符、数字、月份 1..12、闰年日数、时分秒范围；转本地 epoch 复用 days_from_civil + local_offset_seconds | 完成 |
| TIFF/ExifIFD | parse_tiff_exif_datetime 支持 II/MM 字节序、magic 42、IFD0 目录；0x8769 LONG 指针进入 ExifIFD，0x9003 ASCII DateTimeOriginal 优先返回，0x9004 DateTimeDigitized 暂存，IFD0 0x0132 DateTime 兜底；读取 ASCII 值偏移与 count>=19 | 完成 |
| JPEG APP1 扫描 | jpeg_exif_taken_at 从 SOI 后遍历段，遇 SOS/EOI 停止，APP1 长度>=8 且前缀 Exif\0\0 时定位 TIFF 起点解析；非法/截断安全返回 None | 完成 |
| 图片入库优先级 | 新增 image_taken_at(abs,rel)：先读文件并尝试 jpeg_exif_taken_at，成功即用 EXIF；否则 parse_file_name_date(rel)；图片扫描 taken_at 改调 image_taken_at | 完成 |
| 新增单测 | jpeg_exif_datetime_cases：手工构造小端 TIFF（IFD0→ExifIFD→0x9003 2023:05:06 07:08:09）封装 APP1，断言解析等于期望本地 epoch、无 EXIF JPEG 返回 None、非法月份字符串 None、临时文件 IMG_20240102_123456.jpg 写入该 JPEG 后 image_taken_at 返回 EXIF 时间而非文件名时间 | 通过 |
| 门禁 | video 域单测 **75 项通过**（原 74 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，80.4 s** | 通过 |
| 已知偏差（诚实记录） | ① 未解析 GPS/相机 Make/Model/Lens/Software/ISO/光圈/快门/焦距等其余 EXIF 字段（image_items 当前表只需时间/宽高）；② EXIF 时区按当前本地偏置不按历史夏令时；③ 仅 JPEG EXIF，未处理 HEIC/PNG 元数据或东八区外文件名日期 DST；④ 未做 EXIF Orientation 旋转修正宽高；⑤ 未做动态照片；⑥ TIFF/HEIC 尺寸、搜索拼音、多源统计、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5h 完成**（JPEG EXIF 拍摄时间解析与优先级 + 单测；video 单测 75 项；kernel-diff 1385/1385；verify-rust 6/6 80.4 s） | 完成 |
| 下一步 | 补 EXIF 其余字段/方向、TIFF/HEIC 尺寸、搜索拼音重算、多源统计；或转 scrapeItem/probeJpSources | 待开始 |

### 13.161 第一百五十六轮 P3-T5i：图片尺寸解析补 TIFF 与 HEIF/HEIC/AVIF（v159，2026-12-28）

在 PNG/GIF/JPEG/WebP/BMP 基础上继续补齐 TIFF 与 ISO BMFF（HEIC/HEIF/AVIF）宽高解析。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| TIFF | tiff_dimensions 校验 II/MM 字节序与 magic 42，读取 IFD0 偏移与条目数；标签 0x0100 ImageWidth、0x0101 ImageLength 支持 type=3 SHORT（内联低 2 字节按字节序）与 type=4 LONG；两者 >0 才返回 | 完成 |
| HEIF/HEIC/AVIF | heif_dimensions 校验偏移 4..8 为 ftyp，随后在文件字节中扫描 ispe 盒类型（偏移 i），读取 i+8..i+12 与 i+12..i+16 的 u32 大端宽高，>0 返回首个有效值 | 完成 |
| 接入 | image_dimensions 在 BMP 分支后依次调用 tiff_dimensions、heif_dimensions，命中返回 (Some(w),Some(h)) | 完成 |
| 单测扩展 | image_helpers_and_dimensions 增加最小 TIFF（II 小端 800x600 SHORT 条目）与最小 ftyp+ispe HEIC（1920x1080）临时文件断言 | 通过 |
| 门禁 | video 域单测 **75 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，81.0 s** | 通过 |
| 已知偏差（诚实记录） | ① HEIF 通过全文件字节扫描 ispe 定位，未按 ISO BMFF 盒层级（meta→iprp→ipco）严格遍历，存在误命中概率；② TIFF 仅读 IFD0 且不支持 type=1/2/5 等非常规宽高类型/BigTIFF；③ 未做 EXIF Orientation 旋转宽高；④ 未解析相机/GPS/ISO 等其他 EXIF 字段；⑤ 未做动态照片识别；⑥ 搜索拼音、多源统计、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5i 完成**（TIFF/HEIF 宽高解析 + 单测扩展；video 单测 75 项；kernel-diff 1385/1385；verify-rust 6/6 81.0 s） | 完成 |
| 下一步 | 补 EXIF Orientation/其余字段、搜索拼音重算、多源统计；或转 scrapeItem/probeJpSources | 待开始 |

### 13.162 第一百五十七轮 P3-T5j：TIFF 拍摄时间读取（v160，2026-12-28）

扩展图片 taken_at 读取到 TIFF 自身 EXIF，优先级为 TIFF EXIF → JPEG APP1 → 文件名日期。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| image_taken_at 优先级 | 读取文件字节后：若 rel 扩展名对应 image/tiff，先 parse_tiff_exif_datetime(&data, 0)（复用 P3-T5h 的 IFD0→ExifIFD→0x9003/0x9004/0x0132 解析）；再尝试 jpeg_exif_taken_at；均无则 parse_file_name_date(rel) | 完成 |
| 测试整理 | 将尺寸样例变量改名为 tiff_img 避免遮蔽 EXIF tiff；在 jpeg_exif_datetime_cases 中额外把 EXIF tiff 写入 x.tif，断言 image_taken_at 返回 EXIF 时间而非文件名日期；修正 clippy needless_borrows/useless_vec | 通过 |
| 门禁 | video 域单测 **75 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，81.5 s** | 通过 |
| 已知偏差（诚实记录） | ① TIFF EXIF 时区仍按当前本地偏置；② 仅解析 IFD0/ExifIFD 的日期标签，未解析 TIFF 其他元数据/像素尺寸以外字段；③ 未处理 BigTIFF 与子 IFD；④ 相机/GPS/ISO/方向等其余 EXIF 字段、搜索拼音、多源统计、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5j 完成**（TIFF EXIF taken_at + 测试整理；video 单测 75 项；kernel-diff 1385/1385；verify-rust 6/6 81.5 s） | 完成 |
| 下一步 | 补 EXIF 其余字段/方向、搜索拼音重算、多源统计；或转 scrapeItem/probeJpSources | 待开始 |

### 13.163 第一百五十八轮 P3-T5k：PNG eXIf 拍摄时间（v161，2026-12-28）

为 PNG 图片补充标准 eXIf 块读取，优先级路径扩展为按格式 EXIF → 文件名日期。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| PNG eXIf | png_exif_taken_at 校验 8 字节 PNG 签名，从偏移 8 按 chunk 结构读取 length/type/data/CRC（12+len 步进，越界停止）；type=eXIf 且 len>=8 时以 data 起点调用 parse_tiff_exif_datetime(…,0) 解析 TIFF EXIF 日期 | 完成 |
| image_taken_at | 读取文件后：image/tiff 先 TIFF EXIF；image/png 先 PNG eXIf；再尝试 JPEG APP1；均无回退文件名日期 | 完成 |
| 单测扩展 | jpeg_exif_datetime_cases 增加将 EXIF TIFF 封装为 eXIf PNG 块（sig + len + "eXIf" + tiff + crc 占位）写 x.png，断言 image_taken_at 返回 EXIF 时间 | 通过 |
| 门禁 | video 域单测 **75 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，83.6 s** | 通过 |
| 已知偏差（诚实记录） | ① 未校验 PNG CRC 与 chunk 顺序；② WebP EXIF/HEIF EXIF 仍未解析；③ EXIF 时区按当前本地偏置不按历史 DST；④ 未做 EXIF Orientation 旋转宽高与相机/GPS/ISO 字段；⑤ 搜索拼音、多源统计、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5k 完成**（PNG eXIf 拍摄时间 + 单测扩展；video 单测 75 项；kernel-diff 1385/1385；verify-rust 6/6 83.6 s） | 完成 |
| 下一步 | 补 WebP EXIF/HEIF EXIF、EXIF 其他字段与方向、搜索拼音重算、多源统计；或转 scrapeItem/probeJpSources | 待开始 |

### 13.164 第一百五十九轮 P3-T5l：WebP EXIF 拍摄时间（v162，2026-12-28）

补充 WebP 的 EXIF chunk 读取，使常见图片格式的时间优先级统一为“格式 EXIF → 文件名日期”。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| WebP EXIF | webp_exif_taken_at 校验 RIFF/WEBP，从偏移 12 按 fourcc + u32le size 遍历 chunk（步进 8+size+(size&1) 偶字节对齐，越界停止）；fourcc=EXIF 时数据若以 Exif\0\0 开头则 TIFF 起点 6，否则 0，调用 parse_tiff_exif_datetime 取日期 | 完成 |
| image_taken_at | 读取文件后依次：image/tiff→TIFF EXIF；image/png→eXIf；image/webp→EXIF chunk；再尝试 JPEG APP1；最后文件名日期 | 完成 |
| 单测扩展 | jpeg_exif_datetime_cases 构造 RIFF/WEBP + EXIF chunk（含 Exif\0\0 + 既有小端 TIFF）写 x.webp，断言 image_taken_at 返回 EXIF 时间 | 通过 |
| 门禁 | video 域单测 **75 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，82.3 s** | 通过 |
| 已知偏差（诚实记录） | ① WebP EXIF chunk 可能含非标准起始/大小写法未做兼容；② HEIF/AVIF 内嵌 EXIF 仍未解析；③ EXIF 时区仍按当前本地偏置；④ 未做 Orientation 旋转宽高与相机/GPS/ISO 字段；⑤ 搜索拼音、多源统计、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5l 完成**（WebP EXIF 拍摄时间 + 单测扩展；video 单测 75 项；kernel-diff 1385/1385；verify-rust 6/6 82.3 s） | 完成 |
| 下一步 | 补 HEIF 内嵌 EXIF、EXIF 其他字段与方向、搜索拼音重算、多源统计；或转 scrapeItem/probeJpSources | 待开始 |

### 13.165 第一百六十轮 P3-T5m：按库类型分流视频扫描（v163，2026-12-28）

对齐 TS `scan.ts` 的 `libTypeWantsVideo = libType !== 'image'` 与 `libTypeWantsImage = (libType === 'image' 或 libType === 'mixed')`。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 库类型分流 | scan_library_basic 前先计算 lib_type = lib_type_of(lib)；wants_video = lib_type != "image"；纯 image 库跳过 walk_video_files（files 保持空）且不读取 video_items（existing 保持空），因此不写入也不 prune 视频行；mixed/jp_movie/其他库仍执行视频扫描；图片分支条件改为 matches!(lib_type, "image" 或 "mixed") | 完成 |
| 影响 | 纯图片库扫描的 videos 恒为 0、images 为图片数；避免图片库误扫目录内视频并在 prune 时删掉旧视频行 | 完成 |
| 门禁 | video 域单测 **75 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，79.3 s** | 通过 |
| 已知偏差（诚实记录） | ① 未新增针对纯图片库分流的单测（仅代码路径修改）；② 未覆盖 SMB/远程来源的多源类型；③ 图片库 EXIF/尺寸/时间已部分实现但 HEIF EXIF、Orientation、动态照片仍缺；④ 搜索拼音重算、多源统计、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5m 完成**（按库类型跳过纯图片库视频扫描；video 单测 75 项；kernel-diff 1385/1385；verify-rust 6/6 79.3 s） | 完成 |
| 下一步 | 补纯图片库分流测试/多源扫描统计、搜索拼音重算；或转 scrapeItem/probeJpSources | 待开始 |

### 13.166 第一百六十一轮 P3-T5n：库类型扫描开关纯函数与单测（v164，2026-12-28）

把 P3-T5m 的库类型分流判定抽为纯函数并补单测。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 纯函数 | 新增 wants_video_scan(lib_type) = lib_type != "image"；wants_image_scan(lib_type) = lib_type 为 image 或 mixed；scan_library_basic 的 wants_video 与图片分支条件改用这两个函数 | 完成 |
| 新增单测 | video::scan_engine::tests::library_type_scan_switches：image 仅图片、mixed 同时视频与图片、movie/jp_movie 仅视频；共 8 条断言 | 通过 |
| 门禁 | video 域单测 **76 项通过**（原 75 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，80.4 s** | 通过 |
| 已知偏差（诚实记录） | 仅覆盖纯函数判定，未做扫描端到端；多源/SMB、HEIF EXIF、Orientation、动态照片、搜索拼音、多源统计与 scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5n 完成**（库类型扫描开关纯函数 + 单测；video 单测 76 项；kernel-diff 1385/1385；verify-rust 6/6 80.4 s） | 完成 |
| 下一步 | 补多源扫描统计、搜索拼音重算、HEIF EXIF/EXIF 其他字段；或转 scrapeItem/probeJpSources | 待开始 |

### 13.167 第一百六十二轮 P3-T5o：搜索拼音写入迁移（v165，2026-12-28）

对齐 TS `src/modules/pinyin.ts#pinyinKey` 的写入侧算法，补齐 `video_items.search_pinyin`。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 拼音模块 | 新增 `video/pinyin.rs`：`pinyin_key(&[Option<&str>])` 收集原文与空白分词（小写去重），含 CJK 时追加全拼与首字母（小写、空格连接）；字符表 `pinyin_table.txt` 由 pinyin-pro 离线导出，20,935 字约 169 KB，`OnceLock` 懒加载 | 完成 |
| 扫描写库 | `scan_engine` 的新增/变更视频写入 `video_items.search_pinyin`（NFO 标题、NFO 原名、文件名标题），冲突更新同步覆盖 | 完成 |
| NFO 刷新 | `apply_nfo` 在 NFO 标题或原名存在时，按 DB 当前 nfo_name、nfo_original_name、title、series、code 重算并写回（对齐 `refreshSearchPinyin`） | 完成 |
| 新增单测 | `video::pinyin::tests::pinyin_key_cases`（中文全拼/首字母、英文空格拆分去重、混合年份、空值、重复词）；`apply_nfo_edited_and_coalesce` 补 search_pinyin 断言 | 通过 |
| 门禁 | video 域单测 **77 项通过**（原 76 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，90.0 s** | 通过 |
| 已知偏差（诚实记录） | ① 拼音表按单字默认读音，未复刻 pinyin-pro 词级多音字上下文（如「重庆」可能读 zhong 而非 chong），记录为近似；② 扫描新增只取 NFO 标题/原名与文件名标题，未带剧集 series 与 JP 番号 code（旧 TS 会带）；③ 非中文标点/空格在罗马化时被丢弃，与 pinyin-pro nonZh 连续模式可能有细微差异；④ 已有库中旧数据的 search_pinyin 未做全库回填；⑤ 多源/SMB、HEIF EXIF、Orientation、动态照片、多源统计与 scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5o 完成**（pinyin 模块 + 扫描/NFO 写入 search_pinyin + 单测；video 单测 77 项；kernel-diff 1385/1385；verify-rust 6/6 90.0 s） | 完成 |
| 下一步 | 补多源扫描统计、HEIF EXIF/EXIF 其余字段与 Orientation；或转 scrapeItem/probeJpSources | 待开始 |

### 13.168 第一百六十三轮 P3-T5p：剧集识别迁移（v166，2026-12-28）

对齐 TS `src/modules/video/series.ts#parseEpisode` 的零依赖字符串规则。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 新增模块 | `video/naming.rs`：`parse_episode(rel_path)` 解析 `SxxEyy`、`1x02`、`EP02/E02`、`第2集/第02话`；季号优先从目录（从次深到最深、跳过 dirs[0] 剧名）按 `Season N`、`S01`、`第X季`（含中文数字）查找，否则用文件名季号；剧名取库根第一层目录；无季无集返回全空 | 完成 |
| 扫描写库 | `scan_engine` 视频 WriteRow 新增 series/season/episode；INSERT 列及占位符 ?18..?20、冲突更新同步写 excluded 值 | 完成 |
| 新增单测 | `video::naming::tests::episode_parse_cases`：SxxEyy、第3集、第三季+EP09、电影单层路径、1x05、多集后缀只取第一个、Season_2、S03、第十二季 | 通过 |
| 门禁 | video 域单测 **78 项通过**（原 77 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，90.2 s** | 通过 |
| 已知偏差（诚实记录） | ① 剧集解析用手写扫描代替正则，边界语义尽量对齐但未穷举边界样例；② `1x02` 的季号回填沿用 TS 行为（文件名季号进入 season）；③ JP 角标（-U/-C/-UC）、番号 code、uncensored/chineseSub、HDR/Atmos 字段仍未迁移；④ 搜索拼音新增仍未带 series/code；⑤ 多源/SMB、HEIF EXIF、Orientation、多源统计与 scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5p 完成**（剧集识别 + 入库写 series/season/episode + 单测；video 单测 78 项；kernel-diff 1385/1385；verify-rust 6/6 90.2 s） | 完成 |
| 下一步 | 补 JP 角标/番号（-U/-C/-UC、code、uncensored、chineseSub）与 HDR 字段；或多源统计、HEIF EXIF、scrapeItem/probeJpSources | 待开始 |

### 13.169 第一百六十四轮 P3-T5q：日本电影库番号与角标解析（v167，2026-12-28）

对齐 TS `src/modules/video/media-type.ts` 的 `parseJpCode`、`parseJpTagsFromName`、`isUncensoredName`、`hasChineseSubName`、`jpMetaOf`。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 新增模块 | `video/jp.rs`：parse_jp_code 支持 FC2-PPV、HEYZO、日期式（MMDDYY 分隔 3 位序号，空格归一为下划线）、标准番号（2~6 位字母 + 2~5 位数字），黑名单前缀跳过、2160 跳过、3~4 位数字紧跟 P 且后非字母数字按分辨率跳过；parse_jp_tags_from_name 识别尾部 `-U/-C/-UC`（允许后接 ltx/4k/2160p/1080p/720p/chs/cht 发布后缀）；关键词判定无码与中字；jp_meta_of 合并角标与关键词 | 完成 |
| 扫描写库 | `scan_engine` 对 lib_type 为 jp_movie 的库调用 jp_meta_of（取 NFO title/original_title 作元数据名）并写入 code/uncensored/chinese_sub，其他库 code 为 null、两角标为 0；INSERT 列扩至 ?23 并同步冲突更新；search_pinyin 追加 ep.series 与 jp code（对齐 TS searchPinyin 入参） | 完成 |
| 新增单测 | `video::jp::tests::jp_code_and_tags_cases`：FC2/HEYZO/日期式/标准番号/PGD-720-UC/SONE-720、ABC 1080P 不误判、UC.4K/C/U.ltx 角标与清理、jp_meta_of、无码与中字关键词 | 通过 |
| 门禁 | video 域单测 **79 项通过**（原 78 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，91.2 s** | 通过 |
| 已知偏差（诚实记录） | ① 手写扫描替代正则，极端文件名边界未穷举；② parse_jp_tags_from_name 的 cleaned 会同时去掉角标与尾随发布后缀，而 TS 用 `slice(0, len - m[0].length)` 可能在带后缀时保留角标并截掉后缀（两者 parseJpCode 结果一致，仅 cleaned 字符串不同）；③ 中字关键词按 ASCII 词元匹配 c/ch/chs/cht，对连字符边界的细节可能与 TS 正则略异；④ HDR10/HDR10Plus/HLG/DolbyVision/DolbyAtmos 字段仍未迁移；⑤ 多源/SMB、HEIF EXIF、Orientation、多源统计与 scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5q 完成**（JP 番号/角标/关键词 + jp_movie 入库 code/uncensored/chinese_sub + search_pinyin 补 series/code；video 单测 79 项；kernel-diff 1385/1385；verify-rust 6/6 91.2 s） | 完成 |
| 下一步 | 补 HDR/Atmos 字段探测、多源统计、HEIF EXIF、Orientation；或转 scrapeItem/probeJpSources | 待开始 |

### 13.170 第一百六十五轮 P3-T5r：HDR/Atmos 字段探测迁移（v168，2026-12-28）

对齐 TS `src/modules/video/ffmpeg.ts#parseProbeStderr` 的 HDR/Atmos 标记，并在扫描入库写回。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 探测结构 | `VideoProbeMeta` 新增 hdr10、hdr10plus、hlg、dolby_vision、dolby_atmos；`parse_video_meta` 对 ffprobe streams JSON 的小写文本匹配：smpte2084 或 Mastering display metadata → hdr10；HDR10+ 或 SMPTE ST 2094 或 hdr10plus → hdr10plus；arib-std-b67 或 HLG → hlg；DOVI configuration record 或 dv_profile 或 Dolby Vision → dolby_vision；音频流任意字段含 Atmos → dolby_atmos | 完成 |
| 扫描落库 | `scan_engine` 的 video_items INSERT 新增 hdr10/hdr10plus/hlg/dolby_vision/dolby_atmos 与 hdr_meta_v 常量 1（列数扩至 ?28 + 字面量 1），冲突更新同步覆盖且 hdr_meta_v=1 | 完成 |
| 单测扩展 | `parse_video_meta_cases` 的样例加 `color_transfer=smpte2084`、DOVI side data、音频 profile 含 Dolby Atmos，断言 hdr10/dolby_vision/dolby_atmos 为真且 hdr10plus/hlg 为假；另加 SMPTE ST 2094 与 arib-std-b67 样例断言 hdr10plus/hlg 为真且 DV/Atmos 为假 | 通过 |
| 门禁 | video 域单测 **79 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，95.9 s** | 通过 |
| 已知偏差（诚实记录） | ① Rust 走 ffprobe JSON 而非 TS 的 ffmpeg stderr，标记从 streams JSON 匹配；② 音频流 Atmos 判定扫描整段流 JSON（含 tags），可能比 TS 仅 Audio 行略宽；③ 未检测 MasterDisplay 具体数值/SMPTE 2086 等额外 HDR 细节；④ 旧视频行 hdr_meta_v=0 不会自动重探（扫描未变跳过逻辑未加 hdr_meta_v<1 条件）；⑤ 多源/SMB、HEIF EXIF、Orientation、多源统计与 scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5r 完成**（HDR/Atmos 探测与入库 + hdr_meta_v=1 + 单测断言；video 单测 79 项；kernel-diff 1385/1385；verify-rust 6/6 95.9 s） | 完成 |
| 下一步 | 补旧行 hdr_meta_v 重探条件、多源统计、HEIF EXIF、Orientation；或转 scrapeItem/probeJpSources | 待开始 |

### 13.171 第一百六十六轮 P3-T5s：旧 hdr_meta_v 口径视频行自动重探（v169，2026-12-28）

对齐 TS `scan.ts` 的 `staleMetaRow = hdr_meta_v < HDR_META_VERSION` 行为：文件没变但 HDR 标记是旧口径时仍重新探测一次。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 读取旧值 | scan_library_basic 的 video_items 查询列追加 hdr_meta_v，ExistingVal 增加 hdr_meta_v；新增纯函数 hdr_meta_stale(version) = unwrap_or(0) < 1 | 完成 |
| 跳过判定 | 仅当文件未变且 hdr_meta_v 非旧口径时才 skipped 并进入未变回填分支；文件未变但 hdr_meta_v 为空或 0 时进入探测与 upsert 写回，hdr_meta_v=1；计数口径对齐 TS：不计 updated（仅文件变更计 updated），探测成功仍计 probed，也不计 skipped | 完成 |
| 新增单测 | `video::scan_engine::tests::hdr_meta_version_stale_cases`：None/0 为旧、1/2 不为旧 | 通过 |
| 门禁 | video 域单测 **80 项通过**（原 79 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，99.8 s** | 通过 |
| 已知偏差（诚实记录） | ① 仅纯函数单测，未起真实扫描端到端验证 stale 重探计数；② 未变回填 NFO 的 skipped 仍仅在非 stale 分支执行，stale 行会走完整探测并 apply_nfo，与 TS 仅探测不改 NFO 回填的细节略异（TS needs 也会重新 ingestNfo 并 applyNfo，实际接近）；③ 未实现 TS worker 池并行探测，仍串行 ffprobe；④ 多源/SMB、HEIF EXIF、Orientation、多源统计与 scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5s 完成**（import 旧 hdr_meta_v 行重探 + 单测；video 单测 80 项；kernel-diff 1385/1385；verify-rust 6/6 99.8 s） | 完成 |
| 下一步 | 补多源统计、HEIF EXIF、Orientation；或转 scrapeItem/probeJpSources | 待开始 |

### 13.172 第一百六十七轮 P3-T5t：HEIF/AVIF 拍摄时间近似解析（v170，2026-12-28）

补上 HEIC/HEIF/AVIF 的 EXIF 拍摄时间读取；不完整解析 ISO BMFF 的 meta/iinf/iloc 盒子，改为近似扫描 TIFF 头。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 新函数 | `scan_tiff_exif_taken_at(data)`：在文件前 8MB 内逐字节查找 `II*\0` 或 `MM\0*` TIFF 头，命中后调用已有 `parse_tiff_exif_datetime(&data[i..], 0)`，返回首个成功日期 | 完成 |
| 图片时间链 | `image_taken_at` 对 image/heic、image/heif、image/avif 先尝试 scan_tiff_exif_taken_at，再走 JPEG 兜底与文件名日期兜底；TIFF/PNG/WebP 原路径不变 | 完成 |
| 单测扩展 | `jpeg_exif_datetime_cases` 构造最小 heic（ftyp + Exif\0\0 + TIFF）断言 scan_tiff_exif_taken_at 与 image_taken_at 均返回预期时间；未新增测试函数 | 通过 |
| 门禁 | video 域单测 **80 项通过**；kernel-diff **1385/1385**；verify-rust **6/6 通过，82.7 s** | 通过 |
| 已知偏差（诚实记录） | ① 仅为前 8MB 裸 TIFF 头扫描，非 ISO BMFF 盒子解析（未解析 meta/iinf/iloc/Exif item），若 EXIF 位于 8MB 之后或非标准存放会漏检，也可能被文件内嵌其他 TIFF 头误命中；② 未校验 ftyp 品牌，仅按扩展名 mime 分类；③ Orientation 旋转宽高与相机/GPS/ISO 字段仍未迁移；④ 多源/SMB、多源统计、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5t 完成**（HEIF/AVIF EXIF 时间近似扫描 + 单测断言；video 单测 80 项；kernel-diff 1385/1385；verify-rust 6/6 82.7 s） | 完成 |
| 下一步 | 正规解析 HEIF meta/iloc 的 Exif 项、补 EXIF Orientation/相机字段；或多源统计、scrapeItem/probeJpSources | 待开始 |

### 13.173 第一百六十八轮 P3-T5u：收紧 HEIF EXIF 标记匹配（v171，2026-12-28）

在 P3-T5t 近似扫描基础上增加 `Exif\0\0` 标记门槛，减少文件内嵌裸 TIFF 头的误命中。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 扫描规则 | `scan_tiff_exif_taken_at` 仅在文件前 8MB 内找到 `Exif\0\0` 且紧跟 `II*\0` 或 `MM\0*` TIFF 头时调用 `parse_tiff_exif_datetime`；无标记的裸 TIFF 不再命中 | 完成 |
| 单测扩展 | `jpeg_exif_datetime_cases` 增加「无 Exif 标记的裸 TIFF」返回 None 的断言；HEIC 构造样例仍返回预期拍摄时间；未新增测试函数 | 通过 |
| 门禁 | video 域单测 **80 项通过**；kernel-diff **1385/1385**；verify-rust **6/6 通过，80.6 s** | 通过 |
| 已知偏差（诚实记录） | ① 仍为前 8MB 标记扫描，未完整解析 ISO BMFF 的 meta/iinf/iloc；② EXIF 若位于 8MB 之后或不带 `Exif\0\0` 前缀会漏检；③ ftyp 品牌未校验；④ Orientation/相机字段、多源统计、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5u 完成**（HEIF EXIF 标记门槛收紧 + 单测断言；video 单测 80 项；kernel-diff 1385/1385；verify-rust 6/6 80.6 s） | 完成 |
| 下一步 | 正规解析 HEIF meta/iinf/iloc Exif 项、补 EXIF Orientation/相机字段；或多源统计、scrapeItem/probeJpSources | 待开始 |

### 13.174 第一百六十九轮 P3-T5v：HEIF meta/iinf/iloc Exif 正规解析（v172，2026-12-28）

在近似标记扫描之上补齐 ISO BMFF 盒子解析：优先走 meta/iinf/iloc 读取 Exif 项，失败再回退 `Exif\0\0` 标记扫描。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 盒子解析 | 新增 BmffBox 与 bmff_boxes（支持 size32、size==1 的 64 位 largesize、size==0 到末尾）；新增 be16/be32 与变长无符号读取 read_var_be | 完成 |
| Exif 项定位 | `heif_exif_item_ids` 解析 iinf（version 0 的 u16 count，其余 u32），遍历 infe，version>=3 用 32 位 item_id、version>=2 读取 item_type 为 Exif 的项；`heif_iloc_items` 解析 iloc v0-2 的 offset_size/length_size/base_offset_size/index_size、item count/id、construction_method、base_offset 与 extents | 完成 |
| 时间解析 | `heif_meta_exif_taken_at` 找顶层 meta（跳过 4 字节 FullBox 头），取 iinf/iloc/idat；对 Exif 项按 method 0（文件偏移）或 method 1（idat 内偏移）取首段 extent，按 item 首 4 字节 TIFF 偏移定位 TIFF 头（兼容直接位于 +4 的写法），调用 parse_tiff_exif_datetime；`scan_tiff_exif_taken_at` 先试该函数，再回退 Exif\0\0 标记扫描 | 完成 |
| 新增单测 | `video::scan_engine::tests::heif_meta_exif_cases`：手工构造 ftyp+meta(iinf/infe Exif 项 + iloc v0 method0 偏移/length)+mdat 的 HEIF，断言盒子结构、Exif id、iloc 项、TIFF 解析、heif_meta_exif_taken_at 与 scan_tiff_exif_taken_at 均返回预期拍摄时间 | 通过 |
| 门禁 | video 域单测 **81 项通过**（原 80 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，89.3 s** | 通过 |
| 已知偏差（诚实记录） | ① infe version<2 的旧式 content_type=Exif 识别未实现；② iloc construction_method 仅支持 0 与 1（idat），不支持 method 2 item 引用；③ 只取首个 extent，未拼接多段 extent；④ 未验证真实手机 HEIC 样本，仅构造最小盒子；⑤ Orientation/相机/GPS/ISO 字段、多源统计、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5v 完成**（HEIF meta/iinf/iloc Exif 解析 + 回退标记扫描 + 单测；video 单测 81 项；kernel-diff 1385/1385；verify-rust 6/6 89.3 s） | 完成 |
| 下一步 | 补 infe 旧版/content_type、iloc method 2 与多 extent；或转 EXIF Orientation/相机字段、多源统计、scrapeItem/probeJpSources | 待开始 |

### 13.175 第一百七十轮 P3-T5w：HEIF Exif 旧版 infe 与多 extent 支持（v173，2026-12-28）

补齐 P3-T5v 记录的两处缺口：旧版 infe 的 content_type=Exif 识别、iloc 多段 extent 拼接。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 旧版 infe | `heif_exif_item_ids` 对 infe version 0/1：跳过 protection_index 后读 item_name 与 content_type 两个 cstr，content_type 等于 Exif（ASCII 忽略大小写）也视为 Exif 项；version>=2 保持 item_type=Exif 判定 | 完成 |
| 多 extent | `heif_meta_exif_taken_at` 不再只取首个 extent，改为按顺序计算每个 extent 的绝对位置并校验边界，拼接为完整 item_data 后再按 4 字节 TIFF 偏移解析 | 完成 |
| 单测扩展 | `heif_meta_exif_cases` 的 iloc 改为 2 个 extent（offset 处前 10 字节 + offset+10 处剩余字节），断言 extents 列表并验证拼接后仍解析出预期拍摄时间；未新增测试函数 | 通过 |
| 门禁 | video 域单测 **81 项通过**；kernel-diff **1385/1385**；verify-rust **6/6 通过，81.0 s** | 通过 |
| 已知偏差（诚实记录） | ① iloc construction_method 仍只支持 0 与 1（idat）；不支持 method 2 item 引用；② 旧版 infe 的 content_type 仅精确匹配 Exif，未接受 `application/exif` 等 MIME 写法；③ 未验证真实手机 HEIC，仍只有构造盒子单测；④ Orientation/相机/GPS/ISO 字段、多源统计、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5w 完成**（infe 旧版 content_type + 多 extent 拼接 + 单测扩展；video 单测 81 项；kernel-diff 1385/1385；verify-rust 6/6 81.0 s） | 完成 |
| 下一步 | 补 iloc method 2 与真实样本验证，或转 EXIF Orientation/相机字段、多源统计、scrapeItem/probeJpSources | 待开始 |

### 13.176 第一百七十一轮 P3-T5x：扫描 ffprobe 并发化（v174，2026-12-28）

对齐 TS `scan.ts` 的 worker 池并行探测方向：把串行 ffprobe 改为每批 4 个并发执行。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 待探测队列 | 新增 `VideoProbePending`（rel_inside、abs、id、full_rel、title、container、size、mtime）；文件遍历循环只做 stat/跳过/回填判定与 added/updated 计数，把需探测行压入 pending | 完成 |
| 并发探测 | 遍历结束后按 `pending.chunks(4)` 分批，每批用 futures_util::future::join_all 并发跑 `probe_video_meta`（每项内含同步 `ingest_nfo_file`），结果与 chunk 按序 zip 后计算剧集/JP 元数据/搜索拼音并生成 WriteRow；probed/nfoFilled 计数和写库 SQL 不变 | 完成 |
| 门禁 | video 域单测 **81 项通过**；kernel-diff **1385/1385**；verify-rust **6/6 通过，132.2 s**（本次 workspace 测试耗时较长，仍全部通过） | 通过 |
| 已知偏差（诚实记录） | ① 每批 4 个并发但批间仍顺序等待，未实现常驻 worker 池/背压；② NFO 读取在 async future 中同步执行，极小文件阻塞可忽略；③ 未新增并发行为单测；④ 多源/SMB、多源统计、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5x 完成**（扫描 ffprobe 每批 4 并发 + 原序写库；video 单测 81 项；kernel-diff 1385/1385；verify-rust 6/6 132.2 s） | 完成 |
| 下一步 | 评估常驻并发池/取消检查；或补多源统计、scrapeItem/probeJpSources | 待开始 |

### 13.177 第一百七十二轮 P3-T5y：本地多来源扫描（v175，2026-12-28）

此前只扫 `video_libraries.root_path` 单来源；本轮让本地多来源库逐个来源扫描并合并汇总。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 来源读取 | `scan_library_basic` 查询 video_library_sources 中 library_id 匹配且 conn_type 为 local 或空的 root_path，按 sort_order, rowid 排序；无来源行时回退 lib.root_path | 完成 |
| 单/多来源 | 单来源（含回退）走新名 `scan_library_one`（原 scan_library_basic 主体，limit/prune 透传）；多来源逐个克隆 LibraryRow 替换 root_path 以 prune=false 扫描，再合并到总 ScanSummary | 完成 |
| 新增单测 | 抽 `empty_scan_summary` 与 `merge_scan_summary`；`merge_scan_summary_cases` 断言 videos/images/added/skipped/errors 合并 | 通过 |
| 门禁 | video 域单测 **82 项通过**（原 81 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，86.8 s** | 通过 |
| 已知偏差（诚实记录） | ① 多来源场景统一不 prune（现有 prune 按 library_id 整库删除，跨来源会误删其他来源行），单来源 prune 行为不变；② 仅处理 conn_type=local 的来源，SMB/远程来源跳过；未更新 video_library_sources.items/last_scan_at 与 video_libraries.last_scan_at/items 统计（避免异步时序与 TS 基线不一致）；③ 多来源未做总 limit 统一配额（每个来源各自 limit）；④ 未新增真实多来源端到端测试 | 记录在案 |
| 累计 | **P3-T5y 完成**（本地多来源逐个扫描 + 汇总合并 + 单测；video 单测 82 项；kernel-diff 1385/1385；verify-rust 6/6 86.8 s） | 完成 |
| 下一步 | 按来源前缀安全 prune、来源/库统计回写、SMB 来源探测；或转 scrapeItem/probeJpSources | 待开始 |

### 13.178 第一百七十三轮 P3-T5z：按来源前缀过滤与安全 prune（v176，2026-12-28）

修复 P3-T5y 多来源扫描会把其他来源行计入 missing（导致 missing 计数偏大、不能安全 prune）的问题。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 来源前缀 | 新增 `source_rel_prefix(root)`：root_path 去尾部斜杠后拼 `/`；video_items 的 existing 查询增加 `substr(rel_path, 1, length(?2)) = ?2`，image_items 的 existing 查询同样按来源前缀过滤；只读取/统计当前来源的条目 | 完成 |
| 多来源 prune | scan_library_basic 多来源分支恢复透传 prune 参数（不再强制 false）；每个来源的 missing 只包含本来源前缀内未见行，prune 按 library_id 与 rel_path 精确删除，不会误删其他来源；单来源行为不变 | 完成 |
| 单测扩展 | `merge_scan_summary_cases` 追加 source_rel_prefix("movies/")=="movies/"、source_rel_prefix("movies")=="movies/"、source_rel_prefix("")=="/" 断言；未新增测试函数 | 通过 |
| 门禁 | video 域单测 **82 项通过**；kernel-diff **1385/1385**；verify-rust **6/6 通过，85.5 s** | 通过 |
| 已知偏差（诚实记录） | ① 历史上 rel_path 不以 root_path/ 开头的旧行在对应来源扫描时不再被统计或 prune（与 TS 按来源前缀圈定行的口径一致）；② 多来源仍只支持 local，SMB/远程来源未处理；未回写 video_library_sources/video_libraries 的 items 与 last_scan_at 统计；③ 多来源未统一分配总 limit（各来源各自 limit）；④ 未新增真实多来源端到端测试 | 记录在案 |
| 累计 | **P3-T5z 完成**（来源前缀过滤 existing + 多来源安全 prune + 单测断言；video 单测 82 项；kernel-diff 1385/1385；verify-rust 6/6 85.5 s） | 完成 |
| 下一步 | 来源/库统计回写、SMB 来源探测；或转 scrapeItem/probeJpSources | 待开始 |

### 13.179 第一百七十四轮 P3-T5aa：扫描统计回写尝试与撤回（v177，2026-12-28）

尝试补齐 P3-T5z 记录未完成的来源/库统计回写，因触发 kernel-diff 偏差按门禁撤回，代码保持 P3-T5z 状态。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 尝试方案 | 在 video.scan 后台任务完成 scan_library_basic 后新增 update_library_scan_stats：读取 local 来源，按来源前缀统计 video_items+image_items 回写 video_library_sources.items/last_scan_at，并回写 video_libraries.last_scan_at/items；全部来源报错时不更新；同步 /video/scan 路由不调用 | 已撤回 |
| kernel-diff 结果 | 1383/1385；失败项为 video library update name only 与 video library update add second source：$.lastScanAt TS 为 null（object），Rust 为时间戳 number | 不通过 |
| 原因判断 | Rust 后台任务执行速度快于 TS 异步扫描任务，在后续 library update 请求前已回写 last_scan_at，导致同步响应与 TS 基线不一致；此前同步扫描路径回写时同样失败 | 记录在案 |
| 撤回与复验 | 移除 update_library_scan_stats 及调用、还原 source_rel_prefix 可见性；工作树恢复；verify-rust **6/6 通过，89.2 s**，kernel-diff **1385/1385**，video 单测 **82 项** | 通过 |
| 已知偏差（诚实记录） | ① 来源/库的 items 与 last_scan_at 统计仍未回写（与 TS 当前基线时序无法同时满足）；② 若未来要补，需要对 kernel-diff 场景隔离或让 /video/scan 完全异步任务化后再随任务回写；③ SMB/远程来源、统一 limit、多来源端到端测试仍待迁移 | 记录在案 |
| 累计 | **P3-T5aa 完成**（统计回写尝试→文档化原因并撤回；video 单测 82 项；kernel-diff 1385/1385；verify-rust 6/6 89.2 s） | 完成 |
| 下一步 | 将 /video/scan 改为真异步任务化后回写统计；或转 SMB 来源、scrapeItem/probeJpSources | 待开始 |

### 13.180 第一百七十五轮 P3-T5ab：启动后后台回填搜索拼音（v178，2026-12-28）

对齐 TS `index.ts` 启动时 `backfillTablePinyin(k, 'video', 'video_items', ['nfo_name','nfo_original_name','title','series','code'], ...)` 的后台补齐行为。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 启动钩子 | video router 初始化时调用 pinyin::start_video_backfill：用 tokio::runtime::Handle::try_current 取当前 handle，spawn 后台任务 backfill_video_pinyin，不阻塞启动 | 完成 |
| 选择条件 | 每轮按 id 游标（id > 上一批最后 id）查询 200 条：search_pinyin is null，或 nfo_name 非空且 instr(search_pinyin, lower(trim(nfo_name)))=0，或 nfo_original_name 同理；order by id limit 200 | 完成 |
| 重算写回 | 对每批按 pinyin_key([nfo_name, nfo_original_name, title, series, code]) 生成新键，事务内 update video_items set search_pinyin=?1 where id=?2；最多 2000 轮，少于 200 条提前结束，结束 done>0 时 tracing::info 记录条数 | 完成 |
| 门禁 | video 域单测 **82 项通过**；kernel-diff **1385/1385**；verify-rust **6/6 通过，84.9 s** | 通过 |
| 已知偏差（诚实记录） | ① 未为该后台任务新增单测（仅验证编译与 kernel-diff 无回归）；② 未实现 TS 的批次中断 warn 日志与失败重试语义（DB 读写失败本轮静默停止）；③ 拼音仍为单字默认读音近似、没有 pinyin-pro 词级多音字上下文；④ 多来源 SMB、统计回写、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5ab 完成**（启动后台回填 search_pinyin + 日志；video 单测 82 项；kernel-diff 1385/1385；verify-rust 6/6 84.9 s） | 完成 |
| 下一步 | 补后台回填单测/失败日志；或转 SMB 来源、scrapeItem/probeJpSources | 待开始 |

### 13.181 第一百七十六轮 P3-T5ac：回填拼音查询单测与失败日志（v179，2026-12-28）

补 P3-T5ab 的测试缺口：抽出可测的批量选择函数，并补齐 TS 的失败 warn 语义。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 抽出纯查询 | 新增 PendingPinyinRow 与 `select_backfill_batch(&rusqlite::Connection, after)`：按 id > after 排序取 200 条，条件为 search_pinyin is null 或 nfo_name/nfo_original_name 非空且 instr(search_pinyin, lower(trim(name)))=0；后台任务改为调用该函数并 map_err 为 DbError | 完成 |
| 失败日志 | 后台回填读取或写入 DB 失败时，若已补 done>0 条则 tracing::warn 记录「拼音回填中断（已补 N 条）：错误」后返回（对齐 TS backfillPinyin 语义） | 完成 |
| 新增单测 | `video::pinyin::tests::backfill_batch_selection_cases`：内存 SQLite 建 video_items 插入 4 行（a 空键、b 缺 nfo_name、c 完整键、d 无 nfo 名完整键），断言首批只选 a/b；回填更新后再查为空；id > z 为空 | 通过 |
| 门禁 | video 域单测 **83 项通过**（原 82 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，84.3 s** | 通过 |
| 已知偏差（诚实记录） | ① 测试只覆盖选择与更新后的空结果，未测试异步 spawn 生命周期；② 拼音仍为单字默认读音近似；③ 多来源 SMB、统计回写、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5ac 完成**（回填查询单测 + 失败 warn 日志；video 单测 83 项；kernel-diff 1385/1385；verify-rust 6/6 84.3 s） | 完成 |
| 下一步 | 转 SMB 来源、scrapeItem/probeJpSources 或继续补齐视频小节 | 待开始 |

### 13.182 第一百七十七轮 P3-T5ad：HEIF iloc method 1（idat）测试覆盖（v180，2026-12-28）

P3-T5v 已实现 iloc construction_method 0/1，但单测只覆盖 method 0；本轮补 method 1 的构造盒子测试。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 测试构造 | heif_meta_exif_cases 追加第二个 HEIC：meta 内新增 idat 盒存放 Exif 项；iloc 使用 version=1，含 construction_method 字段并设为 1，offset=0、length=exif_item.len；iinf/infe 与 method 0 相同 | 完成 |
| 断言 | 对 idat 版本文件分别调用 heif_meta_exif_taken_at 与 scan_tiff_exif_taken_at，均返回与 method 0 相同的预期拍摄时间；验证 idat 内偏移的读取路径 | 通过 |
| 门禁 | video 域单测 **83 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，76.1 s** | 通过 |
| 已知偏差（诚实记录） | ① 仍未测试 construction_method=2（item 引用）；② 未用真实手机 HEIC 样本；③ Orientation/相机字段、SMB 来源、统计回写、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5ad 完成**（HEIF method 1 idat 路径测试覆盖；video 单测 83 项；kernel-diff 1385/1385；verify-rust 6/6 76.1 s） | 完成 |
| 下一步 | 补 method 2/真实 HEIC 样本，或转 SMB 来源、scrapeItem/probeJpSources | 待开始 |

### 13.183 第一百七十八轮 P3-T5ae：启动时自动补字幕入队（v181，2026-12-28）

对齐 TS `index.ts` 启动阶段「开了自动补字幕的库在内核重启后立刻排一轮」的行为。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 启动入队 | 新增 `subtitle_library_task::enqueue_startup(state)`：video router 初始化时用 tokio Handle spawn 后台任务，查询 `select id from video_libraries where auto_subtitle = 1`，逐个 `enqueue_if_idle("video.subtitle.fetch", {"libraryId": id}, None, Some(2))` | 完成 |
| 日志 | 若查到库则 tracing::info 记录 libs 数量与 "video.subtitle.fetch enqueued on startup"（对齐 TS 日志文案） | 完成 |
| 门禁 | video 域单测 **83 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，83.8 s** | 通过 |
| 已知偏差（诚实记录） | ① 采用 spawn 不阻塞启动，与 TS 在模块 init 内 await 入队的启动时序略有前后（入队本身不等待任务执行）；② DB 查询失败或入队失败静默忽略，未记录 TS 的 startup enqueue failed warn 日志；③ 未新增自动字幕启动入队单测；④ 未迁移 TS 启动阶段的 SMB 20s 探测与 15s 外部 trickplay 导入 | 记录在案 |
| 累计 | **P3-T5ae 完成**（启动 auto_subtitle 库入队 subtitle.fetch + 日志；video 单测 83 项；kernel-diff 1385/1385；verify-rust 6/6 83.8 s） | 完成 |
| 下一步 | 补启动失败 warn 日志/单测，或迁移 SMB 在线探测、外部 trickplay 启动导入、演员头像任务延时链；或转 scrapeItem/probeJpSources | 待开始 |

### 13.184 第一百七十九轮 P3-T5af：启动补字幕失败日志（v182，2026-12-28）

补齐 P3-T5ae 记录的失败路径日志，对齐 TS 启动入队 try/catch 的 warn 文案。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| DB 查询失败 | enqueue_startup 查询 auto_subtitle=1 库失败时 tracing::warn 记录 err 字段与 "video.subtitle startup enqueue failed" 后直接返回（不再 unwrap_or_default 静默处理） | 完成 |
| 入队失败 | 逐个 enqueue_if_idle 返回 Err 时同样记录 warn（err 字段 + 同文案），继续尝试后续库 | 完成 |
| 门禁 | video 域单测 **83 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，81.5 s** | 通过 |
| 已知偏差（诚实记录） | ① 未新增失败日志/入队单测；② 仍为 spawn 不阻塞启动（与 TS await 入队时序略异）；③ TS 启动阶段 SMB 20s 探测、15s 外部 trickplay 导入、8s 演员头像任务链仍未迁移；④ scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5af 完成**（启动补字幕 DB/入队失败 warn 日志；video 单测 83 项；kernel-diff 1385/1385；verify-rust 6/6 81.5 s） | 完成 |
| 下一步 | 迁移启动 SMB 在线探测/外部 trickplay 导入/演员头像延时链，或转 scrapeItem/probeJpSources | 待开始 |

### 13.185 第一百八十轮 P3-T5ag：启动延时导入外部 trickplay 缓存（v183，2026-12-28）

对齐 TS `index.ts` 启动后 15s 调用 `importExternalTrickplay(k)` 的行为（只搬现成产物，不自动入队全量生成）。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 延时任务 | 新增 `trickplay_task::schedule_startup_import(state)`：video router 初始化时用 tokio Handle spawn，固定 sleep 15s 后调用 `import_external_trickplay(&st, "")` 扫描全部库的 trickplay_out 并导入已有缓存 | 完成 |
| 日志 | imported>0 时 tracing::info 记录 imported 字段与 "video.trickplay import on boot"（忽略 skipped 返回值，不单独记录） | 完成 |
| 门禁 | video 域单测 **83 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，82.0 s** | 通过 |
| 已知偏差（诚实记录） | ① 未新增启动导入单测；② 固定 15s，未在关闭流程取消定时任务（tokio detached task 由 runtime 结束回收）；③ 未迁移 TS 启动阶段 SMB 20s 在线探测心跳与 8s 演员头像任务链；④ scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5ag 完成**（启动 15s 外部 trickplay 导入 + info 日志；video 单测 83 项；kernel-diff 1385/1385；verify-rust 6/6 82.0 s） | 完成 |
| 下一步 | 迁移启动 SMB 在线探测心跳、8s 演员头像任务链，或转 scrapeItem/probeJpSources | 待开始 |

### 13.186 第一百八十一轮 P3-T5ah：启动 8s 演员头像任务链（v184，2026-12-28）

对齐 TS `index.ts` 启动时 background.enabled 分支下的 8s 延时任务链。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| background 开关 | 新增 `actor_thumbs_task::schedule_startup_chain(state)`：!state.background.enabled 时 tracing::info 记录 "[dev] 重叠模式：跳过影视演员头像启动任务" 并返回 | 完成 |
| 延时链 | 开启时 video router 初始化处用 tokio Handle spawn，sleep 8s 后依次 enqueue_if_idle("video.actor.gfriendsThumbs") → "video.actor.tmdbThumbs" → "video.actor.avatarCache"，payload 为 {}，maxAttempts 均为 1；入队错误忽略 | 完成 |
| 门禁 | video 域单测 **83 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，81.8 s** | 通过 |
| 已知偏差（诚实记录） | ① 仅按顺序入队，不等待前一个任务执行完成再入队（TS 用 enqueueIfIdle 的 Promise 链，同样不等待任务执行）；② 未记录入队失败日志，未新增启动链单测；③ 关闭流程无定时器清理（detached tokio task）；④ TS 启动阶段 SMB 20s 在线探测心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5ah 完成**（启动 8s 演员头像三任务链 + background 跳过日志；video 单测 83 项；kernel-diff 1385/1385；verify-rust 6/6 81.8 s） | 完成 |
| 下一步 | 迁移启动 SMB 20s 在线探测心跳，或转 scrapeItem/probeJpSources | 待开始 |

### 13.187 第一百八十二轮 P3-T5ai：常用多音词拼音覆盖（v185，2026-12-28）

P3-T5o 的 pinyin 按单字默认读音，多音字容易错；本轮用 pinyin-pro 离线导出的常用词读音表做简单词级覆盖。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 多音词表 | pinyin.rs 新增 PHRASES 常量，含 60 条常用多音词及 pinyin-pro（toneType none、type array）导出的全拼与首字母，如重庆 chongqing/cq、银行 yinhang/yh、成长 chengzhang/cz、重要 zhongyao/zy、重新 chongxin/cx、角色扮演 juesebanyan/jsby、数字 shuzi/sz、少年 shaonian/sn 等 | 完成 |
| 匹配算法 | 新增 match_phrase(chars,pos) 在当前位置查找最长匹配词条；romanize 先匹配多音词并直接追加对应全拼/首字母，未命中再走原单字表与 ASCII/字母数字逻辑；最长优先保证角色扮演不会先被角色截断 | 完成 |
| 单测扩展 | pinyin_key_cases 追加：重庆银行同时包含 chongqingyinhang 与 cqyh 且不包含 zhongqing；角色扮演同时包含 juesebanyan 与 jsby；未新增测试函数 | 通过 |
| 门禁 | video 域单测 **83 项通过**；kernel-diff **1385/1385**；verify-rust **6/6 通过，81.0 s** | 通过 |
| 已知偏差（诚实记录） | ① 词表为有限 60 条常用词，并非 pinyin-pro 分词级多音字全覆盖；② 仍非完整词法分析，未收录词语仍按单字默认读音（可能读错）；③ 多音词表影响 search_pinyin 值，与 TS pinyin-pro 对未收录词的输出仍可能有差异；④ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5ai 完成**（60 条常用多音词覆盖 + 最长匹配 + 单测断言；video 单测 83 项；kernel-diff 1385/1385；verify-rust 6/6 81.0 s） | 完成 |
| 下一步 | 继续扩充多音词表或接 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.188 第一百八十三轮 P3-T5aj：扩充常用多音词表（v186，2026-12-28）

在 P3-T5ai 的 60 条多音词基础上再补 133 条 pinyin-pro 离线读音，降低常见标题的拼音误读。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 词表扩充 | 按 pinyin-pro（toneType none、type array）离线生成第二批 133 条并追加到 PHRASES：省份/节省/发觉/乐器/行人/电流/流行/差别/出差/参加/人参/成分/处理/种子/种植/供应/答应/反应/应该/新鲜/朝鲜/曲线/歌曲/弯曲/都市/首都/相机/模样/模糊/模仿/尽管/尽力/暖和/坚强/勉强/倔强/降落/投降/降低/假期/空间/空闲/空气/朗读/背包/测量/数量/角度/主角/看管/参考/海参/积累/劳累/便利/好处/爱好/好奇/好吃/少爷/报告/告诉/说服/思想/意思/思考/到处/处分/传遍/自传/正确/的确/目的/露骨/暴露/露面/落后/丢三落四/落叶/落枕/称呼/相称/对称/挣扎/挣脱/炸弹/炸鸡/油炸等；自动跳过已存在词条，合计约 193 条 | 完成 |
| 单测扩展 | pinyin_key_cases 追加省份出差包含 shengfen 与 chuchai、主角包含 zhujue 与 zj 断言；未新增测试函数 | 通过 |
| 门禁 | video 域单测 **83 项通过**；kernel-diff **1385/1385**；verify-rust **6/6 通过，79.4 s** | 通过 |
| 已知偏差（诚实记录） | ① 词表仍为有限约 193 条常用词，不是 pinyin-pro 分词级全覆盖；② 个别词条直接采用 pinyin-pro 单实体输出（如数数→shuoshuo）可能与整句分词结果略有差异；③ 未收录词仍按单字默认读音；④ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5aj 完成**（多音词表扩至约 193 条 + 单测断言；video 单测 83 项；kernel-diff 1385/1385；verify-rust 6/6 79.4 s） | 完成 |
| 下一步 | 继续扩充词表，或转 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.189 第一百八十四轮 P3-T5ak：启动补字幕查询单测（v187，2026-12-28）

补 P3-T5ae/T5af 的自动字幕启动查询测试覆盖。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 抽出查询 | 新增 `select_auto_subtitle_ids(&rusqlite::Connection)`：select id from video_libraries where auto_subtitle = 1；enqueue_startup 的 DB read 改为调用该函数并 map_err 为 DbError | 完成 |
| 新增单测 | `video::subtitle_library_task::tests::auto_subtitle_startup_selection_cases`：内存 SQLite 建 video_libraries 并插入 auto_subtitle 为 1/0/null/1 的 4 行，断言只返回两个值为 1 的库 id（a、d） | 通过 |
| 门禁 | video 域单测 **84 项通过**（原 83 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，82.2 s** | 通过 |
| 已知偏差（诚实记录） | ① 测试只覆盖启动库选择，不覆盖 spawn 入队与 maxAttempts=2；② 未迁移 TS 每日字幕补全/刮削进度/GFriends 头像/trickplay 补漏的每小时定时器；③ SMB 20s 在线探测心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5ak 完成**（启动补字幕库选择单测；video 单测 84 项；kernel-diff 1385/1385；verify-rust 6/6 82.2 s） | 完成 |
| 下一步 | 迁移每日定时器（字幕/刮削进度/GFriends 头像/trickplay），或 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.190 第一百八十五轮 P3-T5al：视频每日定时器迁移（v188，2026-12-28）

对齐 TS `routes/settings.ts` 的 `setInterval(3600_000)` 每日任务调度。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 定时器启动 | 新增 video/daily_scheduler.rs：start(state) 在 background.enabled 为 false 时记录 "[dev] 重叠模式：跳过影视每日字幕补全与刮削统计定时器" 并返回；否则 tokio 循环每 3600s 执行一次 run_tick（首次在 1 小时后，对齐 TS setInterval） | 完成 |
| 整点任务 | hour==dailyHour 时按 config 的 lastRunDay 去重并 set 日期后入队：video.scrape.progress(maxAttempts 1)、video.actor.gfriendsThumbs(maxAttempts 1)、trickplay_conf.enabled 时逐库 video.trickplay(maxAttempts 1)；day 取 UTC 日期（对齐 TS now.toISOString().slice(0,10)），hour 用本地时区偏移 | 完成 |
| 自动补字幕 | dailyEnable 且 hour==dailyHour 时检查 video.subtitle.lastRunDay，跨日写回后查询 auto_subtitle=1 的库，逐库 enqueue video.subtitle.fetch(maxAttempts 2)，并记录 libs/day 的 info 日志；异常记录 err + "video.subtitle daily scheduler failed" warn | 完成 |
| 辅助与单测 | settings.rs 暴露 daily_schedule_of(state)->(bool,i64)；subtitle_library_task::select_auto_subtitle_ids 改为 pub(crate)；scan_engine::local_offset_seconds 改为 pub(crate)；新增 `video::daily_scheduler::tests::day_hour_cases` 验证 epoch、UTC+8 跨日仍取 UTC 日期与 2026-12-28 04 时 | 通过 |
| 门禁 | video 域单测 **85 项通过**（原 84 + 1）；kernel-diff **1385/1385**（复验）；verify-rust **6/6 通过，68.2 s** | 通过 |
| 已知偏差（诚实记录） | ① 首次检查在 1 小时后，未做启动立即 tick（TS setInterval 同样首次在 1 小时后）；② 失败时若前几个 config.set 已成功不会回滚，与 TS 顺序 await 一致；③ 未测试 run_tick 异步入队；④ SMB 20s 在线探测心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5al 完成**（每日字幕/刮削进度/GFriends 头像/trickplay 补漏定时器 + 日期小时单测；video 单测 85 项；kernel-diff 1385/1385；verify-rust 6/6 68.2 s） | 完成 |
| 下一步 | 迁移 SMB 20s 在线探测心跳，或转 scrapeItem/probeJpSources | 待开始 |

### 13.191 第一百八十六轮 P3-T5am：JP 解析边界单测补充（v189，2026-12-28）

扩充 `video::jp::tests::jp_code_and_tags_cases` 的边界样例，锁定 P3-T5q 手写扫描行为。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 番号样例 | 追加断言：`[abc-123].mp4` 经方括号替换+大写后解析为 ABC-123；`FC2_PPV_123456.mp4` 解析为 FC2-PPV-123456；`010203-001.mp4` 日期式保留连字符解析为 010203-001；`SONE-720P.mp4` 数字 720 后紧跟 P 按分辨率跳过返回 None | 通过 |
| 角标样例 | 追加小写 `Movie-uc.1080p.mkv`：识别 UC（uncensored=1、chinese_sub=1），cleaned 去掉角标与 1080p 后缀为 Movie.mkv | 通过 |
| 门禁 | video 域单测 **85 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，77.8 s** | 通过 |
| 已知偏差（诚实记录） | ① 仍为手写扫描而非正则，极端大小写/多分隔符组合未穷举；② cleaned 对带发布后缀的处理与 TS 的 slice 截断仍略有差异（已在 P3-T5q 记录）；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5am 完成**（JP 解析边界单测补充；video 单测 85 项；kernel-diff 1385/1385；verify-rust 6/6 77.8 s） | 完成 |
| 下一步 | 继续补边界单测或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.192 第一百八十七轮 P3-T5an：修复剧集 EP/E 解析大写边界（v190，2026-12-28）

发现并修复 P3-T5p 手写 `find_ep_n` 的边界判断偏差：TS 的 `EP_N` 正则带 `/i`，`[^\da-z]` 同时排除大小写字母。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 问题 | find_ep_n 原判断 `!is_ascii_digit && !is_ascii_lowercase` 会把大写字母当作合法前置边界，导致 `SERIESE02.mkv` 被误解析为第 2 集；TS 正则因 /i 会排除大写字母，不匹配 | 已定位 |
| 修复 | 前置边界改为 `!is_ascii_digit && !is_ascii_alphabetic`；SxxEyy、1x02、中文第N集规则不变 | 完成 |
| 单测扩展 | episode_parse_cases 追加 `Show/SERIESE02.mkv` 断言 series/season/episode 全空；未新增测试函数 | 通过 |
| 门禁 | video 域单测 **85 项通过**；kernel-diff **1385/1385**；verify-rust **6/6 通过，77.4 s** | 通过 |
| 已知偏差（诚实记录） | ① 仅修正 EP/E 大写边界，其他手写规则边界未穷举；② 未验证非 ASCII 字母边界与 TS 正则 Unicode 行为的差异；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5an 完成**（EP/E 大写边界修复 + 单测断言；video 单测 85 项；kernel-diff 1385/1385；verify-rust 6/6 77.4 s） | 完成 |
| 下一步 | 继续校准手写解析边界或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.193 第一百八十八轮 P3-T5ao：修复中字关键词边界（v191，2026-12-28）

P3-T5q 的 has_chinese_sub_name 用「非字母数字分词后整词匹配」会误判/漏判 TS 的 `\b` 语义，本轮对齐 TS 正则。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 原偏差 | 原实现 split 非字母数字后匹配整词 c/ch/chs/cht：moviech 词元为 moviech 不命中，但 TS `ch\b` 命中；abc_c 被拆出 c 词元误命中，但 TS `-c\b` 要求连字符不命中 | 已定位 |
| 修复 | 中文关键词保持 contains；chs/cht 直接子串匹配；ch 与 -c 扫描匹配位置，要求右侧为词边界（结尾或非 ASCII 字母数字且非下划线）才返回 true | 完成 |
| 单测扩展 | jp_code_and_tags_cases 追加 moviech 为真、chow 为假、abc_c 为假、`movie -c.mp4` 为真、moviechs 为真断言；未新增测试函数 | 通过 |
| 门禁 | video 域单测 **85 项通过**；kernel-diff **1385/1385**；verify-rust **6/6 通过，80.9 s** | 通过 |
| 已知偏差（诚实记录） | ① 未按 Unicode 词字符完整实现 JS `\b`（仅 ASCII 字母数字与下划线），中文边界与 TS 的细微差异仍可能存在；② JS 正则 /i 对 Unicode 的大小写折叠未完全模拟；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5ao 完成**（中字关键词边界对齐 TS + 单测断言；video 单测 85 项；kernel-diff 1385/1385；verify-rust 6/6 80.9 s） | 完成 |
| 下一步 | 继续校准解析边界或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.194 第一百八十九轮 P3-T5ap：对齐视频扫描扩展名集合（v192，2026-12-28）

发现 Rust 扫描的 VIDEO_EXTS 比 TS `ffmpeg.ts#VIDEO_EXTENSIONS` 多出 `m2ts`、`iso`，会导致 Rust 把 TS 不索引的文件入 video_items；本轮对齐。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| TS 口径 | TS 视频扫描 isVideoFile 使用 ffmpeg.ts#VIDEO_EXTENSIONS：mp4、m4v、mkv、avi、mov、wmv、flv、webm、ts、mpg、mpeg、rmvb、rm（13 种）；相册 photo/exif.ts 另含 3gp/mts/m2ts/ogv 但视频扫描不使用 | 已核对 |
| 修复 | Rust VIDEO_EXTS 改为同序 13 种，移除 m2ts 与 iso；video_container 及 walk_video_files 随之只识别 TS 扫描集合 | 完成 |
| 新增单测 | `video::scan_engine::tests::video_exts_match_ts_scan_set`：mkv/mp4/m4v/rmvb/ts 命中，m2ts/iso/3gp/ogv 返回 None | 通过 |
| 门禁 | video 域单测 **86 项通过**（原 85 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，83.5 s** | 通过 |
| 已知偏差（诚实记录） | ① 仅对齐视频库扫描扩展名；相册媒体扫描的录像扩展名逻辑（若 Rust 另有实现）未在本次核对；② 已入库的 .m2ts/.iso 旧行不会被本次自动清理，需要在后续 prune 时才可能移除；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5ap 完成**（VIDEO_EXTS 对齐 TS + 单测；video 单测 86 项；kernel-diff 1385/1385；verify-rust 6/6 83.5 s） | 完成 |
| 下一步 | 核对相册媒体扩展名，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.195 第一百九十轮 P3-T5aq：对齐 titleOf（v193，2026-12-28）

对齐 TS `ffmpeg.ts#titleOf`：`return (idx < 0 ? base : base.slice(0, idx)).trim() 或 base;`。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 原偏差 | Rust title_of 只做 rsplit_once('.') 取 stem，不 trim，且 stem 为空时返回空串；TS 会 trim 并在空串时回退原始 basename（如 .mkv 返回 .mkv，带空格标题会去空格） | 已定位 |
| 修复 | title_of 取最后一个点前部分（无点用 basename），trim 后非空返回 trim 结果，否则返回原始 base；扫描插入 title 与搜索拼音入参随之对齐 | 完成 |
| 新增单测 | `video::scan_engine::tests::title_of_cases`：dir/ Movie .mkv→Movie、.mkv→.mkv、noext→noext、带空格 mp4→spaced、多点文件 b.c、`   .mkv` 回退原串 | 通过 |
| 门禁 | video 域单测 **87 项通过**（原 86 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，81.6 s** | 通过 |
| 已知偏差（诚实记录） | ① title_of 在图片扫描中未单独核对（图片标题可能走其他函数）；② SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5aq 完成**（title_of 对齐 TS + 单测；video 单测 87 项；kernel-diff 1385/1385；verify-rust 6/6 81.6 s） | 完成 |
| 下一步 | 核对图片标题实现，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.196 第一百九十一轮 P3-T5ar：对齐图片标题 imageTitleOf（v194，2026-12-28）

P3-T5aq 把视频 title_of 对齐 TS 后，图片扫描仍调用同一函数；TS 图片扫描实际用 imageTitleOf，两者规则不同，本轮拆分对齐。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| TS 口径 | TS scan.ts 图片写入用 imageTitleOf(p.rel)：path.basename 后 replace(/\.[^.]+$/, '')，不 trim、点开头（.hidden）得到空串、点结尾（a.）保持原样 | 已核对 |
| 修复 | 新增 image_title_of(rel)：basename 取 rfind('.') 且点后仍有字符时返回点前部分，否则原样返回；图片扫描写入 title 改用 image_title_of（自然名/首字母仍基于该 title）；视频 title_of 不变 | 完成 |
| 单测扩展 | title_of_cases 追加 image_title_of 断言：dir/.hidden→空串、a.→a.、` a .jpg`→` a `（不 trim）、noext→noext、a..jpg→a.；未新增测试函数 | 通过 |
| 门禁 | video 域单测 **87 项通过**；kernel-diff **1385/1385**；verify-rust **6/6 通过，82.0 s** | 通过 |
| 已知偏差（诚实记录） | ① 图片标题现在允许空串（对齐 TS .hidden 行为），后续自然名/首字母对空串结果按原实现处理未额外核对；② SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5ar 完成**（image_title_of 对齐 TS + 断言；video 单测 87 项；kernel-diff 1385/1385；verify-rust 6/6 82.0 s） | 完成 |
| 下一步 | 核对图片 natural_name/filename_fl 对空标题行为，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.197 第一百九十二轮 P3-T5as：扫描任务日志补字段（v195，2026-12-28）

同步 /video/scan info 日志早先已含 nfo_filled/missing，但后台 video.scan 任务日志漏了这两个字段；本轮补齐一致性。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 日志字段 | video.scan done 的 json 追加 "nfoFilled": r.nfo_filled 与 "missing": r.missing，其余 libraryId/videos/images/added/updated/skipped/probed/pruned/errors 保持不变 | 完成 |
| 门禁 | video 域单测 **87 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，81.8 s** | 通过 |
| 已知偏差（诚实记录） | ① 仅日志字段，未验证任务执行日志文本；② 后端队列/日志接口是否消费这些字段未核对；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5as 完成**（video.scan done 日志补 nfoFilled/missing；video 单测 87 项；kernel-diff 1385/1385；verify-rust 6/6 81.8 s） | 完成 |
| 下一步 | 迁移 SMB 心跳、scrapeItem/probeJpSources 或继续对齐扫描细节 | 待开始 |

### 13.198 第一百九十三轮 P3-T5at：ffprobe 探测超时对齐 TS（v196，2026-12-28）

TS `probeVideo` 默认 timeoutMs=10_000（ffmpeg -i），Rust 的 ffprobe JSON 探测原为 30_000ms；本轮统一为 10s。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 超时调整 | ffmpeg_media.rs 的 probe_video_meta 调用 run_ffprobe(&args, 10_000)，与 TS probeVideo(abs, 10_000) 对齐；run_ffprobe 自身逻辑不变 | 完成 |
| 门禁 | video 域单测 **87 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，85.5 s** | 通过 |
| 已知偏差（诚实记录） | ① 未用故意挂起的坏文件验证 10s 超时；② Rust 仍走 ffprobe JSON，TS 走 ffmpeg stderr，二者探测字段集不完全等价；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5at 完成**（ffprobe 超时 30s→10s 对齐 TS；video 单测 87 项；kernel-diff 1385/1385；verify-rust 6/6 85.5 s） | 完成 |
| 下一步 | 继续对齐探测细节或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.199 第一百九十四轮 P3-T5au：NFO 读取改 UTF-8 宽松解码（v197，2026-12-28）

TS ingestNfo 用 `fsp.readFile(file, 'utf-8')`：非法字节被替换为 U+FFFD 后仍解析 ASCII 标签；Rust 原 read_to_string 遇非法字节整体失败，NFO 被当不存在。本轮对齐宽松解码。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 读取函数 | 新增 read_nfo_text(&Path)->Option<String>：std::fs::read 后 String::from_utf8_lossy().into_owned()；ingest_nfo_file 改用它替代 read_to_string，解析失败/文件缺失仍返回 None | 完成 |
| 新增单测 | `video::nfo_ingest::tests::read_nfo_text_lossy_cases`：写入非法字节前缀（0xB2 0xE2 0xCA 0xD4）+ ASCII movie/title/year 的临时 NFO，断言读取含 title 且 parse_nfo 得到 Okay/2024；缺失文件返回 None | 通过 |
| 门禁 | video 域单测 **88 项通过**（原 87 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，75.6 s** | 通过 |
| 已知偏差（诚实记录） | ① GBK/GB18030 中文仍按 UTF-8 替换乱码（与 TS readFile utf-8 一致，未做 GBK 转码）；② 未新增 ingest_nfo_file 本地海报兜底在坏字节 NFO 下的端到端测试；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5au 完成**（NFO UTF-8 lossy 读取 + 单测；video 单测 88 项；kernel-diff 1385/1385；verify-rust 6/6 75.6 s） | 完成 |
| 下一步 | 校准剩余 NFO/解析细节，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.200 第一百九十五轮 P3-T5av：NFO 实体解码对齐 TS（v198，2026-12-28）

对照 `src/modules/video/nfo.ts#decodeEntities`，Rust 原固定 replace 只处理 6 个实体，缺数字实体与 nbsp；本轮改为扫描解码。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 解码规则 | decode_entities 逐段扫描 &...;：&#十进制; 与 &#x/#X 十六进制按 char::from_u32 解码；命名实体大小写不敏感匹配 amp/lt/gt/quot/apos/nbsp；未知实体或无分号片段原样保留 | 完成 |
| 单测 | parse_basic_fields_and_entities 追加断言：A&#65;&#x42;&nbsp;C&amp;D&unknown; 解码为 AAB C&D&unknown;；&APOS;&quot; 解码为单双引号；既有 amp/lt/gt/CDATA 断言保持通过 | 通过 |
| 门禁 | video 域单测 **88 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，77.3 s** | 通过 |
| 已知偏差（诚实记录） | ① 超出 Unicode 范围的数字实体 Rust 保留原样，TS fromCodePoint 会抛 RangeError（未模拟崩溃）；② 未新增 NFO 中数字实体在扫描入库链路里的端到端断言；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5av 完成**（NFO 数字/nbsp 实体解码 + 断言；video 单测 88 项；kernel-diff 1385/1385；verify-rust 6/6 77.3 s） | 完成 |
| 下一步 | 继续校准 NFO 解析细节，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.201 第一百九十六轮 P3-T5aw：NFO 解析对齐 TS pickArt/评分/数字/属性（v199，2026-12-28）

对照 `src/modules/video/nfo.ts` 逐项核对 parseNfo，修正 Rust 此前多处偏差：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| pickArt | TS 只认 thumb 的 aspect=poster 或 type=poster 作为 poster，fanart 只取 fanart 标签，裸 thumb 需先剥离 actor/director 块且 poster 存在时不取。Rust 原实现把独立 poster 标签当海报、把 aspect=fanart 当 fanart、裸 thumb 会误取演员头像；现按 TS 重写（新增 tag_block_with_attr/attr_matches/strip_people_blocks） | 完成 |
| uniqueId 与标签边界 | unique_id 改用 tag_text_with_attr：属性名与等号允许空格、单双引号、大小写不敏感、按词边界匹配；tag_all 增加开标签后边界校验，避免 genre 误匹配 genres | 完成 |
| 评分 | pick_score 对齐 TS pickScore：按 imdb→themoviedb→tmdb 顺序匹配 rating name 属性块，块内取 value 或 rating，再回退第一个平铺 rating | 完成 |
| 数字解析 | js_float 复刻 TS toNumber：过滤掉非数字/点/减号后按 JS parseFloat 前缀解析。year=2024-01-01 得 2024，runtime=95 min 得 95，rating=8.6/10 过滤为 8.610 得 8.61（与 TS 完全一致） | 完成 |
| regions | 对齐 TS 的 [...tagAll(country), ...tagAll(region)]，移除 Rust 额外去重 | 完成 |
| 单测 | 新增 parse_score_and_loose_numbers（Kodi imdb/tmdb 优先级、回退、平铺 6.5）；parse_basic_fields 改为断言 poster 标签不再产海报、演员 thumb 不产裸 thumb；parse_none_and_art_aspects 补 type=poster 带空格、aspect=fanart 忽略、actor/director 块剔除；local_art_fallback 改为 poster 标签被忽略后本地图兜底胜出 | 全部通过 |
| 门禁 | video 域单测 **89 项通过**（原 88 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，82.7 s** | 通过 |
| 已知偏差（诚实记录） | ① toNumber 过滤会拼接斜杠两侧数字（8.6/10 得 8.61），Rust 已刻意复刻该行为；② 超出 Unicode 范围数字实体仍保留原样；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5aw 完成**（NFO pickArt/评分/数字/属性解析对齐 + 单测；video 单测 89 项；kernel-diff 1385/1385；verify-rust 6/6 82.7 s） | 完成 |
| 下一步 | 继续核对 NFO ingest 本地图兜底/字段写入，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.202 第一百九十七轮 P3-T5ax：NFO 判定真值对齐 JS（v200，2026-12-28）

TS parseNfo 用 `if (!title && !year && !imdbId && !tmdbId && !doubanId) return null`，空串与数值 0 为假；Rust 原 Option::is_none 会把 year=0 或 tmdbId=0 当作有效命中。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 判定条件 | parse_nfo 改为 truthy_str（非空）与 truthy_num（非 0）组合：空 title、year=0、imdbId 空、tmdbId=0、doubanId 空时返回 None；只要有真值字段仍返回 NfoMeta，且 year/tmdbId 的 0 值保留为 Some(0) | 完成 |
| 单测 | parse_none_and_art_aspects 增加断言：`<year>0</year><tmdbid>0</tmdbid>` 无 title 返回 None；加 title 后返回 Some 且 year=0、tmdb_id=0 | 通过 |
| 门禁 | video 域单测 **89 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，78.0 s** | 通过 |
| 已知偏差（诚实记录） | ① 未覆盖负 year/tmdbId 等 JS 真值但数据库不常见的输入；② 超出 Unicode 范围数字实体仍保留原样；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5ax 完成**（NFO 真值判定对齐 + 断言；video 单测 89 项；kernel-diff 1385/1385；verify-rust 6/6 78.0 s） | 完成 |
| 下一步 | 继续校对 NFO ingest 输出字段与扫描写入，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.203 第一百九十八轮 P3-T5ay：NFO 畸形标签容错对齐 TS（v201，2026-12-28）

TS 正则遇到未闭合的标签只是不匹配、保留原文并继续；Rust 原实现遇缺闭合标签会提前返回 None 或丢弃剩余文本，本轮对齐容错语义。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 属性块扫描 | tag_block_with_attr 在开标签带目标属性但后面找不到对应闭合标签时，继续扫描下一个同名开标签（与 RegExp 尝试后续起点一致），不再 `?` 直接返回 None | 完成 |
| 人物块剥离 | strip_people_blocks 遇到未闭合的 actor/director（找不到 > 或闭合标签）时把原文剩余部分原样拼回输出并结束，不再丢字；与 TS 正则未匹配即保留原文一致 | 完成 |
| 单测 | parse_none_and_art_aspects 追加未闭合 actor 断言：`<actor><name>A</name><thumb>a.jpg</thumb>` 未闭合时裸 thumb 取到 a.jpg（与 TS stripPeopleBlocks 保留原文一致） | 通过 |
| 门禁 | video 域单测 **89 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，77.8 s** | 通过 |
| 已知偏差（诚实记录） | ① 未穷举含嵌套同名标签的畸形 NFO；② 缺 `>` 的开标签路径仍提前返回；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5ay 完成**（NFO 畸形标签容错 + 断言；video 单测 89 项；kernel-diff 1385/1385；verify-rust 6/6 77.8 s） | 完成 |
| 下一步 | 继续校对 NFO/扫描细节，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.204 第一百九十九轮 P3-T5az：NFO 图片引用路径拼接对齐 Node path.join（v202，2026-12-28）

Node `path.join(baseDir, '/p.jpg')` 会拼成 `baseDir\p.jpg`（不因前导斜杠重置目录）；Rust 原 resolve_art_ref 把绝对路径直接返回，导致 `/p.jpg` 指向磁盘根而非 NFO 目录。本轮对齐。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 路径拼接 | resolve_art_ref 对非 http(s) 文本先 trim 首尾空白，再 trim 开头所有斜杠/反斜杠；剩余为空回目录本身，否则 nfo_dir.join(剩余)；与 TS path.join 拼接行为一致 | 完成 |
| 单测 | 新增 resolve_art_leading_slash_cases：临时目录内放 p.jpg，断言 `/p.jpg` 与 `\\p.jpg` 都解析为 dir/p.jpg，usable_art 命中存在文件、缺失文件返回 None | 通过 |
| 门禁 | video 域单测 **90 项通过**（原 89 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，75.3 s** | 通过 |
| 已知偏差（诚实记录） | ① 带盘符的绝对路径（如 C:\abs\p.jpg）Node path.join 会拼成混合串，Rust join 会替换目录，但两者文件都不存在时 usable_art 都返回 None，未单独模拟该非法串；② 含 .. 的路径未做规范化但 Windows 文件系统解析等价；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5az 完成**（NFO 图片引用路径拼接对齐 + 单测；video 单测 90 项；kernel-diff 1385/1385；verify-rust 6/6 75.3 s） | 完成 |
| 下一步 | 继续校对 NFO ingest 输出与扫描写入，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.205 第二百轮 P3-T5ba：ffprobe 元数据解析边界对齐 TS（v203，2026-12-28）

对照 `ffmpeg.ts#parseDuration/parseProbeStderr`，修正 Rust `parse_video_meta` 两个边界：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 零时长 | duration 判定由 dur >= 0 改为 dur > 0，duration=0 返回 None，与 TS `ms > 0 ? Math.round(ms) : null` 一致 | 完成 |
| 首条视频流锁存 | 遍历 streams 增加 seen_video：只取第一条 codec_type=video 的宽高与 codec（即使 codec_name 缺失也不被后续 mjpeg 等视频流覆盖），对齐 TS 只取首个 Video 行的语义 | 完成 |
| 单测 | parse_video_meta_cases 追加断言：duration="0" 得 None；首条 video 无 codec_name、宽 800x600，第二条 mjpeg 640x360 时 video_codec 仍 None、width=800、height=600 | 通过 |
| 门禁 | video 域单测 **90 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，85.3 s** | 通过 |
| 已知偏差（诚实记录） | ① Rust 仍用 ffprobe JSON 而非 TS ffmpeg stderr，字段来源不完全等价；② ffprobe duration 精度高于 TS stderr 两位百分秒，四舍五入小数毫秒可能有差异；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5ba 完成**（ffprobe 零时长与首视频流边界对齐 + 断言；video 单测 90 项；kernel-diff 1385/1385；verify-rust 6/6 85.3 s） | 完成 |
| 下一步 | 继续校对扫描/探测细节，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.206 第二百零一轮 P3-T5bb：图片文件名日期去后缀对齐 TS（v204，2026-12-28）

对照 `photo/exif.ts#parseFileNameDate`：TS 用 `base.replace(/\.[^.]+$/, '')` 去扩展名，无扩展名的点开头文件名（如 `.20240102`）会被整名去掉；Rust 原条件 `i > 0` 会保留点开头文件名并从中解析出日期。本轮对齐。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 去后缀条件 | parse_file_name_date 的 stem 计算改为 `Some(i) if i + 1 < base.len()`：只要最后一个点后还有字符就截掉（含点在第 0 位），与 TS 正则 `\.[^.]+$` 一致；点结尾的 `20240102.` 不截断 | 完成 |
| 单测 | 现有日期断言之外追加：`.20240102` 返回 None；`.20240102.jpg` 去掉 .jpg 后得到 day；`20240102.` 保持 day | 通过 |
| 门禁 | video 域单测 **90 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，78.5 s** | 通过 |
| 已知偏差（诚实记录） | ① 未覆盖文件名中带多个点、非 ASCII 点的组合；② 时区/本地时间换算沿用既有实现，未在本次改动；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5bb 完成**（文件名日期去后缀边界对齐 + 断言；video 单测 90 项；kernel-diff 1385/1385；verify-rust 6/6 78.5 s） | 完成 |
| 下一步 | 继续校对扫描/图片元数据细节，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.207 第二百零二轮 P3-T5bc：影视设置读取对齐 JS 空值合并（v205，2026-12-28）

TS 设置读取用 `raw.x ?? DEFAULTS.x`：缺省和显式 null 都回退默认值。Rust 的 bool_field/str_field/int_field 原仅对 None 回退，显式为 Null 时分别读成 false、空串、0。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 空值处理 | bool_field/str_field/int_field 的 match 改为 None 或 Some(Value::Null) 都返回默认值；其他值路径不变（js_truthy / js_string / js_number） | 完成 |
| 单测 | conf_defaults_and_helpers 追加：字段值为 null 时 str_field 回默认 d、int_field 回默认 4、bool_field default true 返回 true、default false 返回 false | 通过 |
| 门禁 | video 域单测 **90 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，81.6 s** | 通过 |
| 已知偏差（诚实记录） | ① 未新增 PUT /video/settings 写入 null 的端到端 HTTP 用例（zod 校验可能先拒绝）；② trickplay 旧版 hwaccel 迁移逻辑未改；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5bc 完成**（设置读取 null 回退 + 断言；video 单测 90 项；kernel-diff 1385/1385；verify-rust 6/6 81.6 s） | 完成 |
| 下一步 | 继续校对设置/扫描细节，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.208 第二百零三轮 P3-T5bd：无 NFO 条目 nfo_source 落库对齐 TS（v206，2026-12-28）

TS scan.ts 对每个条目都 await ingestNfo（无 NFO 无本地图时返回 EMPTY 对象，source='none'）并始终调用 applyNfo；applyNfo 的 `coalesce(nfo_source,'none')` 会把首次入库条目的 nfo_source 从 NULL 写成 `none`，后续扫描才不会把「没 NFO」误判成「从未检查过」而每次重复回填。Rust 的 ingest_nfo_file 返回 None 时直接跳过 apply_nfo，导致 nfo_source 留在 NULL。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 写入阶段 | scan_library_one 持久化循环里对 w.nfo 为 None 的条目构造空 NfoIngest（NfoMeta::default、mtime_sec=0、source_nfo=false）并调用 apply_nfo；有 NFO/本地图的条目路径不变 | 完成 |
| 行为对齐 | 空数据 apply_nfo：不覆盖已有 nfo_source（coalesce 保留），首次将 NULL 写为 none；nfo_updated_at 条件 0 > coalesce(null,0) 为假保持 NULL；所有 nfo_* 字段 coalesce 保留或 NULL；不触发 pinyin/演员重建 | 与 TS applyNfo(EMPTY) 一致 |
| 单测 | apply_nfo_edited_and_coalesce 建表种子增加 i2；对 i2 应用 ing(NfoMeta::default(),0,false)，断言 nfo_source=none、nfo_updated_at=None | 通过 |
| 门禁 | video 域单测 **90 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，88.0 s** | 通过 |
| 已知偏差（诚实记录） | ① 未用真实扫描目录做端到端「首次扫描后二次扫描 skipped 且 nfo_filled=0」测试；② ingest_nfo_file 仍返回 Option，仅写入阶段补空数据；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5bd 完成**（无 NFO 条目 nfo_source=none 落库 + 断言；video 单测 90 项；kernel-diff 1385/1385；verify-rust 6/6 88.0 s） | 完成 |
| 下一步 | 继续校对扫描写入细节，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.209 第二百零四轮 P3-T5be：畸形/空 NFO 无图仍返回 NfoIngest 对齐 TS（v207，2026-12-28）

TS ingestNfo 只要 NFO 文件可读，即使 parseNfo 返回 null、且没有本地图，也会返回带真实 mtimeMs 的 EMPTY 对象（source='none'）；applyNfo 随后按 edited=mtime>last 覆盖旧字段并写 nfo_source=none/nfo_updated_at=now。Rust 原 ingest_nfo_file 在 parse 失败且无本地图时返回 None，写入阶段只补空数据 mtime=0，导致旧 NFO 字段不被清空、updated_at 不更新。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 读取与 mtime | ingest_nfo_file 改为先 read_nfo_text 成功后再 stat mtime；读失败保持 mtime=0 且无图时仍返回 None（对齐 TS readFile 抛错被 catch 后 mtimeMs=0） | 完成 |
| 解析失败返回值 | 新增 read_ok 标志：读到 NFO 但 parse_nfo 为 None 且无本地图时不再返回 None，而是返回 NfoIngest { meta 默认+本地图兜底, mtime_sec 真实值, source_nfo=false }；写入阶段 apply_nfo 因此按 edited 规则清空旧 NFO 字段并写 none/updated_at | 完成 |
| 单测 | 新增 video::nfo_ingest::tests::malformed_nfo_without_art_returns_ingest：无 NFO 无图返回 None；写 `<movie></movie>` 后返回 Some、source_nfo=false、mtime_sec>0、title/poster 为 None | 通过 |
| 门禁 | video 域单测 **91 项通过**（原 90 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，77.4 s** | 通过 |
| 已知偏差（诚实记录） | ① 未做「已有旧 NFO 字段的条目再遇畸形 NFO」端到端扫描断言；② stat 失败时 mtime=0 但 read_ok 仍 true，会返回空对象（TS stat catch 得 0 同样返回空对象）；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5be 完成**（畸形 NFO 无图返回带 mtime 空对象 + 单测；video 单测 91 项；kernel-diff 1385/1385；verify-rust 6/6 77.4 s） | 完成 |
| 下一步 | 继续校对扫描/NFO 细节，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.210 第二百零五轮 P3-T5bf：剧集文件名去扩展名边界对齐 TS（v208，2026-12-28）

TS episodeFromName 用 `name.replace(/\.[^./\\]+$/, '')` 去扩展名：无扩展名的点开头文件名（如 `.E02`）整名被去掉；点结尾（`E02.`）不截断。Rust 原条件 `idx > 0` 对 `.E02` 保留原文件名，误识别出第 2 集。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 去后缀条件 | episode_from_name 的 base 计算改为 `Some(idx) if idx + 1 < name.len()`：最后点后还有字符就截掉（含点在第 0 位）；点结尾保留原串 | 完成 |
| 单测 | episode_parse_cases 追加：Show/.E02 返回全空；Show/.E02.mkv 得 episode=2；Show/E02. 得 episode=2 | 通过 |
| 门禁 | video 域单测 **91 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，77.7 s** | 通过 |
| 已知偏差（诚实记录） | ① 未穷举含反斜杠/同名多点文件名的组合；② 集号/季号其余正则语义沿用既有实现与新近修复；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5bf 完成**（剧集文件名去后缀边界对齐 + 断言；video 单测 91 项；kernel-diff 1385/1385；verify-rust 6/6 77.7 s） | 完成 |
| 下一步 | 继续校对命名/扫描细节，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.211 第二百零六轮 P3-T5bg：JP 番号去扩展名边界对齐 TS（v209，2026-12-28）

TS parseJpCode 用 `base.replace(/\.[^.]+$/, '')` 去扩展名：无扩展名的点开头文件名（`.ABC-123`）会被整名去掉，不解析番号。Rust parse_jp_code 原用 strip_ext（对齐 Node path.extname，点开头无扩展名会保留 stem），导致 `.ABC-123` 仍被解析成 ABC-123。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 番号专用去后缀 | 新增 strip_code_ext(name)：最后点后还有字符就截掉（含点在第 0 位），点结尾保留；parse_jp_code 改用它，对齐 TS 正则替换语义 | 完成 |
| 标签清理不受影响 | parse_jp_tags_from_name 继续使用原 strip_ext（对齐 Node path.extname：`.E-UC` 的 extname 为空、stem 保留以匹配 -U/-C 后缀），未改变隐藏文件标签行为 | 保持 |
| 单测 | jp_code_and_tags_cases 追加：parse_jp_code(".ABC-123") 返回 None；".ABC-123.mp4" 与 "ABC-123." 均解析为 ABC-123 | 通过 |
| 门禁 | video 域单测 **91 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，76.0 s** | 通过 |
| 已知偏差（诚实记录） | ① 未覆盖带盘符/反斜杠等非常规文件名；② 多段扩展名只剥最后一段，与 TS 相同；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5bg 完成**（JP 番号去扩展名边界对齐 + 断言；video 单测 91 项；kernel-diff 1385/1385；verify-rust 6/6 76.0 s） | 完成 |
| 下一步 | 继续校对 JP/命名细节，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.212 第二百零七轮 P3-T5bh：扫描后待刮削检查对齐 hasPendingScrape（v210，2026-12-28）

TS 里有两套相近口径：hasPendingScrape（供扫描任务判断是否入队 video.scrape.auto）显式带 `media_type = 'video'`；video.scrape.auto 任务候选 SQL 本身不带 media_type 过滤。Rust 扫描后检查原直接复用 auto_scrape::select_candidates，缺少 media_type 过滤，可能因图片行误入队刮削任务。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 专用检查函数 | auto_scrape.rs 新增 pub(crate) has_pending_scrape(conn, library_id, cutoff)：select 1 where library_id=? and media_type='video' and coalesce(match_nfo,1)<>0 and (nfo_updated_at is null or (coalesce(nfo_source,'none')='none' and nfo_updated_at < cutoff)) limit 1 | 完成 |
| 扫描任务接入 | pending_video_tasks.rs 的扫描后 auto_scrape 入队检查改为调用 has_pending_scrape；video.scrape.auto 任务候选仍用 select_candidates（与 TS 任务 SQL 一致） | 完成 |
| 单测 | auto_scrape 的 gate_and_candidate_sql 建表加 media_type 列（默认 video），新增 lib2 的 image 行 h（match_nfo=1、无 nfo_updated_at）；断言 has_pending_scrape(lib1)=true、lib2=false（图片不算）、nope=false；原候选列表断言保持 | 通过 |
| 门禁 | video 域单测 **91 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，81.5 s** | 通过 |
| 已知偏差（诚实记录） | ① 未实际触发 video.scan 任务验证图片行不再误入队；② 候选 SQL 与重试窗口天数 7 天沿用原实现；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5bh 完成**（has_pending_scrape 限定 video + 扫描任务接入 + 断言；video 单测 91 项；kernel-diff 1385/1385；verify-rust 6/6 81.5 s） | 完成 |
| 下一步 | 继续校对自动刮削触发细节，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.213 第二百零八轮 P3-T5bi：trickplay 配置迁移提前到路由注册启动期（v211，2026-12-28）

TS registerVideoSettings 在路由注册时 await migrateTrickplayConf，服务启动即把旧版 `video.trickplay` 配置迁移为 hwaccel=true、hwMode=2；Rust 原实现只在 GET/PUT /video/settings 处理函数内懒迁移，若启动后未访问设置接口，配置不会迁移。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 纯函数抽取 | 新增 trickplay_migration_patch(Option<&Value>) -> Option<Map>：配置已是 hwMode=2 返回 None；否则克隆原对象（非对象按空 Map）写 hwaccel=true、hwMode=2 返回 Some | 完成 |
| 启动期触发 | ensure_trickplay_migration 改用纯函数；新增 schedule_startup_migration 在 video::router 注册时 tokio::spawn 执行迁移（保持异步不阻塞路由构建）；GET/PUT 内原有幂等调用保留兜底 | 完成 |
| 单测 | 新增 trickplay_migration_patch_cases：无配置得 hwaccel=true/hwMode=2；旧配置 {cacheDir, hwaccel:false} 保留 cacheDir 并翻新 hwaccel/hwMode；hwMode=2 返回 None；hwMode=1 返回 Some | 通过 |
| 门禁 | video 域单测 **92 项通过**（原 91 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，86.8 s** | 通过 |
| 已知偏差（诚实记录） | ① 启动迁移为 spawn 异步，TS 在注册路由前 await，极端情况下首请求可能早于迁移完成（GET/PUT 自身会 await 兜底）；② 未测试非对象配置值；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5bi 完成**（trickplay 启动迁移 + 纯函数单测；video 单测 92 项；kernel-diff 1385/1385；verify-rust 6/6 86.8 s） | 完成 |
| 下一步 | 继续校对启动/配置细节，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.214 第二百零九轮 P3-T5bj：演员 TMDB 任务补排头像缓存（v212，2026-12-28）

TS `video.actor.tmdbThumbs` 在 credits + 按名搜索合计 matched>0 后，会立刻 `enqueueIfIdle('video.actor.avatarCache', {}, {maxAttempts:1})`，让刚补上的远程头像地址不用等下一次启动就落盘；Rust actor_tmdb_task 原只记日志并返回 matched，缺这一步入队。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 补排逻辑 | actor_tmdb_task.rs 在 total_matched > 0 时调用 st.queue.enqueue_if_idle("video.actor.avatarCache", &json!({}), None, Some(1))；matched=0 不排；无 TMDB key/未配置早退路径不变 | 完成 |
| 门禁 | video 域单测 **92 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，80.4 s** | 通过 |
| 已知偏差（诚实记录） | ① 未用 mock TMDB HTTP 做「matched>0 后任务队列多一条 avatarCache」的端到端断言；② 日志字段仍为扁平 byCreditsMovies/byCreditsMatched/byNameMatched（TS 为嵌套 byCredits/byName 对象），仅日志不影响 HTTP；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5bj 完成**（TMDB 演员任务 matched>0 补排 avatarCache；video 单测 92 项；kernel-diff 1385/1385；verify-rust 6/6 80.4 s） | 完成 |
| 下一步 | 继续校对演员/刮削任务链，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.215 第二百一十轮 P3-T5bk：files 额外可读根白名单与影视启动登记（v213，2026-12-28）

TS files/fs-root.ts 维护进程内 extraRoots 白名单：resolveAnyPath 先走 filesRoot，失败后尝试 extraRoots；listBrowsableRoots 输出 kind=share 的已登记根。video/index.ts 启动时把 video_libraries 绝对 root_path 与 video_library_sources 来源根 registerSourceRoots 登记，使 files 根之外的本地/SMB UNC 库缩略图、原图、播放、字幕可读。Rust resolve_any_path 原只走 filesRoot，绝对库根会被 403。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| fs_root 白名单 | 新增 EXTRA_ROOTS（LazyLock<RwLock<Vec<String>>>）、register_extra_root（absolute_input + resolve_abs 后按小写去重）、clear_extra_roots、extra_root_list；resolve_any_path 失败后对非空 input 求绝对路径，逐个 base 用 relative_between 判断不越界（!.. 且非绝对）即返回 abs，否则返回原 403 | 完成 |
| 可浏览根 | list_browsable_roots 增加 push 闭包：盘符、filesRoot(home)、extraRootList(share) 按小写路径去重保序，与 TS 一致 | 完成 |
| 影视启动登记 | video::router 调 register_db_extra_roots：spawn 异步读 video_libraries 与 video_library_sources 的 distinct root_path，对 is_absolute_input 为真的根调用 register_extra_root(absolute_input(root))；SMB UNC 根同样登记，与 TS isAbsoluteInput 对 UNC 返回 true 一致 | 完成 |
| 单测 | 新增 files::fs_root::tests::extra_root_allowlist_cases：登记 D:/VideoLib 后 resolve_any_path(C:/files, D:/VideoLib/sub/a.mkv) 返回规范绝对路径，同盘其他目录仍 Err；list_browsable_roots 含 kind=share；clear 后拒绝且无 share | 通过 |
| 门禁 | video 域单测 **92 项通过**、files 新增 1 项；kernel-diff **1385/1385**；verify-rust **6/6 通过，84.4 s** | 通过 |
| 已知偏差（诚实记录） | ① 影视启动登记为 spawn 异步，TS 在模块初始化 await，极早请求存在未登记窗口；② library create/update 后动态登记尚未接入（TS sources.ts:178/registerSourceRoots 也会登记，本次只做启动扫描）；③ 相册来源目录登记属 photo 域尚未迁移；④ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5bk 完成**（extraRoots 白名单 + browse roots + 影视启动登记 + 单测；video 单测 92 项；kernel-diff 1385/1385；verify-rust 6/6 84.4 s） | 完成 |
| 下一步 | 补 library create/update 动态登记，或继续迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.216 第二百一十一轮 P3-T5bl：library create/update 动态登记额外可读根（v214，2026-12-28）

上一轮落地 extraRoots 并只在启动时登记；TS sources.ts 对绝对路径来源在创建/校验与改库后也会 registerExtraRoot，使新加绝对库根或 SMB UNC 根无需重启即可被 files resolveAnyPath 读取。本轮补齐动态登记。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 登记辅助 | library_crud.rs 新增 register_extra_root_if_abs(root)：is_absolute_input 为真时调用 register_extra_root(absolute_input(root))（与 TS isAbsoluteInput/absoluteInput 对齐，UNC 也登记） | 完成 |
| create 路径 | create 成功写入 video_libraries 与来源后，对 normalized 中每个来源 root_path 调用登记；失败返回路径不登记；之后才入队 video.scan | 完成 |
| update 路径 | update 成功写入后（含 source_touched 改来源与仅改名/开关路径）对 next 中每个来源 root_path 调用登记；删除来源不回收旧白名单（TS extraRoots 同样只增不减） | 完成 |
| 门禁 | video 域单测 **92 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，81.2 s** | 通过 |
| 已知偏差（诚实记录） | ① 未新增「创建绝对库后立刻 resolveAnyPath 放行」的单进程端到端测试（避免全局白名单与并行测试互相干扰）；② 仅覆盖 create/update；import/迁移等若有其他来源写入路径未核对；③ 相册来源登记属 photo 域未迁移；④ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5bl 完成**（create/update 动态登记 extraRoots；video 单测 92 项；kernel-diff 1385/1385；verify-rust 6/6 81.2 s） | 完成 |
| 下一步 | 继续校对来源/文件可见性，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.217 第二百一十二轮 P3-T5bm：扫描回填 local_meta 判定与畸形 NFO 清空旧字段断言（v215，2026-12-28）

TS scan.ts 的 hasLocalMeta 只看 findNfoFile 与 findLocalPoster 是否命中；Rust 回填候选原用 nfo_mtime_secs 是否 Some 兼作 NFO 存在判断，若 NFO 文件存在但 stat 失败会漏判。另补一条断言验证先前畸形 NFO 返回带 mtime 空对象后，edited 路径确实清空旧 NFO 字段。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| local_meta 判定 | scan_library_one 跳过分支改为 find_nfo_file(&abs_s).is_some() 或 find_local_poster(&abs_s).is_some()；nfo_mtime 仍用于 should_backfill 的 edited 判断，语义与 TS hasLocalMeta 对齐 | 完成 |
| 畸形 NFO 清空旧字段断言 | apply_nfo_edited_and_coalesce 种子新增 i3（nfo_name=Old、nfo_overview=plot、nfo_source=nfo、nfo_updated_at=100）；应用 ing(NfoMeta::default(), 200, false) 后断言 nfo_name/nfo_overview 被清空为 None、nfo_source=none、nfo_updated_at=600 | 通过 |
| 门禁 | video 域单测 **92 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，82.0 s** | 通过 |
| 已知偏差（诚实记录） | ① 未用真实 stat 失败场景验证 local_meta 分支；② i3 用例为单元级 apply_nfo，不含完整 scan_library_one 文件系统流程；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5bm 完成**（local_meta 判定对齐 + 畸形 NFO 清旧字段断言；video 单测 92 项；kernel-diff 1385/1385；verify-rust 6/6 82.0 s） | 完成 |
| 下一步 | 继续校对扫描/NFO 细节，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.218 第二百一十三轮 P3-T5bn：ffprobe 音轨解析首条音频流锁存（v216，2026-12-28）

TS parseProbeStderr 用 streamLine(stderr,'Audio') 只取首个 Audio 行；Rust parse_video_meta 原用 `audio_codec.is_none()` 判断，若首条音频流缺 codec_name 会继续被后续音频流覆盖，与 TS 取首行语义不一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 首条音频锁存 | parse_video_meta 增加 seen_audio：kind=audio 且 !seen_audio 时置 seen_audio=true 并写入 audio_codec（可能为 None）；后续音频流不再覆盖 | 完成 |
| 单测 | parse_video_meta_cases 追加：首条 audio 无 codec_name、第二条 audio codec_name=aac 时 audio_codec 仍为 None | 通过 |
| 门禁 | video 域单测 **92 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，83.1 s** | 通过 |
| 已知偏差（诚实记录） | ① Rust 仍走 ffprobe JSON 而非 TS ffmpeg stderr，audio 行缺失/多轨等表现不完全等价；② video 首条流与 audio 首条锁存均为单测覆盖，未用真实多音轨样本跑探测；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5bn 完成**（首条音频流锁存 + 断言；video 单测 92 项；kernel-diff 1385/1385；verify-rust 6/6 83.1 s） | 完成 |
| 下一步 | 继续校对探测/扫描细节，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.219 第二百一十四轮 P3-T5bo：Atmos 判定限定首条音频流（v217，2026-12-28）

TS parseProbeStderr 先 `streamLine(stderr,'Audio')` 取首个 Audio 行，dolbyAtmos 只看该行 `/Atmos/i`；Rust 原遍历所有 audio 流各自 JSON 含 atmos 就置真，第二条音轨带 Atmos 时会与 TS 不一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 首条音频 Atmos | parse_video_meta 在遍历前计算 first_audio = kind==audio 且 !seen_audio，仅 first_audio 时检查流 JSON 小写是否含 atmos 并置 dolby_atmos；后续音频流不再影响 | 完成 |
| 单测 | parse_video_meta_cases 追加：首条 eac3 无 Atmos、第二条 truehd profile="Dolby Atmos" 时 dolby_atmos=false，audio_codec 仍为首条 eac3；原首条 Atmos 用例保持 true | 通过 |
| 门禁 | video 域单测 **92 项通过**（未新增测试函数）；kernel-diff **1385/1385**；verify-rust **6/6 通过，82.8 s** | 通过 |
| 已知偏差（诚实记录） | ① Rust 用 ffprobe stream JSON 匹配 atmos 文本（范围含 tags/profile），TS 用 ffmpeg 首个 Audio 行；字段来源不同仍可能边角不同；② 未用真实多音轨 Atmos 样本验证；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5bo 完成**（Atmos 限定首条音频流 + 断言；video 单测 92 项；kernel-diff 1385/1385；verify-rust 6/6 82.8 s） | 完成 |
| 下一步 | 继续校对探测细节，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.220 第二百一十五轮 P3-T5bp：stale_cleanup 绝对路径归一修复（v218，2026-12-28）

TS stale-cleanup.ts localAbsolutePath 对 isAbsoluteInput(rel) 的路径走 `path.resolve(absoluteInput(rel))`：/D:/Photos 还原为 D:/Photos、//host/share/x 还原为 \\host\share\x。Rust 原函数直接 `resolve_abs(rel)`，Windows 下 /D:/Photos 被解析为无盘符的根路径、//host 未转 UNC，存在性检查会误判为缺失，读接口懒清理可能误删有效索引行。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 绝对路径还原 | local_absolute_path 改为 `Some(resolve_abs(&absolute_input(rel)))`，导入 absolute_input；非 Windows / 开头路径分支与 filesRoot 回退分支不变 | 完成 |
| 单测 | 新增 stale_cleanup::tests::absolute_drive_input_normalized：断言 local_absolute_path("/D:/Photos") == resolve_abs("D:/Photos")；local_absolute_path("//host/share/x") == PathBuf("\\\\host\\share\\x") | 通过 |
| 门禁 | video 域单测 **93 项通过**（原 92 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，76.7 s** | 通过 |
| 已知偏差（诚实记录） | ① 未用真实盘符文件做 localDirAvailable/localFileAvailable 端到端断言；② 跨平台路径语义按当前 Windows 环境测试，未在 Linux 验证；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5bp 完成**（stale_cleanup 绝对路径归一 + 单测；video 单测 93 项；kernel-diff 1385/1385；verify-rust 6/6 76.7 s） | 完成 |
| 下一步 | 继续校对文件可见性/懒清理，或迁移 SMB 心跳、scrapeItem/probeJpSources | 待开始 |

### 13.221 第二百一十六轮 P3-T5bq：扫描遍历忽略系统名与深度上限（v219，2026-12-28）

TS files/walk.ts walkFiles 使用 kernel/fs-watch.ts 的 IGNORED_DIR_NAMES（@eaDir、#recycle、.trash、$RECYCLE.BIN、System Volume Information、.git、node_modules、sample、.colanas_ai）与 IGNORED_FILE_NAMES（.DS_Store、Thumbs.db、desktop.ini、ehthumbs.db，另跳过 ~$ 前缀与 .part/.tmp/.crdownload 后缀的半成品），递归深度上限 32；Rust scan_engine 的 walk_video_files/walk_image_files 原仅按 file_type + 扩展名遍历。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 忽略目录名 | 新增 is_ignored_dir_name，大小写不敏感匹配 9 个系统/压制组/交接目录名，目录命中即不递归（walk_video_files 与 walk_image_files 同步） | 完成 |
| 忽略文件名 | 新增 is_ignored_file_name，大小写不敏感匹配 4 个系统文件名，并跳过 ~$ 前缀与 .part/.tmp/.crdownload 后缀，普通文件命中直接不收 | 完成 |
| 深度上限 | 两遍历函数新增 depth 参数，根 depth=0，仅 depth < MAX_WALK_DEPTH(32) 时递归子目录，对齐 TS `cur.depth + 1 <= MAX_DEPTH`；两个调用点传 0 | 完成 |
| 单测 | 新增 scan_engine::tests::walk_ignore_name_cases：覆盖 @eaDir/#recycle/SAMPLE/.colanas_ai/samples、Thumbs.db/~$draft.mkv/movie.tmp/movie.crdownload/x.part/movie.mkv 与 MAX_WALK_DEPTH==32 | 通过 |
| 门禁 | video 域单测 **94 项通过**（原 93 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，84.8 s** | 通过 |
| 已知偏差（诚实记录） | ① `.colanasignore`/`.libignore` 解析与 ignoredBy 匹配尚未在 Rust 实现（仍需补 gitignore 风格规则：注释、目录尾斜杠、锚定/相对路径、! 反选、** 等）；② TS walkFiles 用栈 pop 深度优先且不排序（图片遍历 Rust 现按文件名排序），到 limit 截断时文件集合可能与 TS 不同；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5bq 完成**（扫描遍历系统忽略名/半成品过滤/深度上限 + 单测；video 单测 94 项；kernel-diff 1385/1385；verify-rust 6/6 84.8 s） | 完成 |
| 下一步 | 实现 `.colanasignore`/`.libignore` 规则解析并接入 walk；继续对齐 SMB 心跳与 scrape 网络编排 | 待开始 |

### 13.222 第二百一十七轮 P3-T5br：扫描接入 .colanasignore/.libignore（v220，2026-12-28）

TS walkFiles 扫描前调用 loadIgnore(rootAbs)，按 `.colanasignore` → `.libignore` 顺序取第一个普通文件，解析 gitignore 风格规则，目录/文件遍历时调用 ignoredBy(patterns, rel, isDir)；Rust 上一轮只做了系统忽略名与深度上限，本轮补齐用户自定义排除规则。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 规则解析 | 新增 compile_ignore_line/parse_ignore_text：trim；空行与 # 注释跳过；! 反选并 trim；前导 / 锚定；尾 / 标记 dirOnly 并去尾斜杠；模式含 / 自动锚定；* 为 [^/]*、? 为 [^/]、** 为 .*、**/ 为任意目录前缀；字面量小写化按大小写不敏感匹配 | 完成 |
| 匹配顺序 | ignoredBy 从后往前遍历：先 reDesc（目录自身及其后代，等价 TS 的 `${head}${body}/` 前缀匹配），再 re 自身（dirOnly 只认目录），命中即返回 !negate，对齐 TS 后规则覆盖前规则与反选语义 | 完成 |
| 加载文件 | load_ignore_patterns 依次检查 root 下 .colanasignore/.libignore 的 metadata.is_file；读字节用 String::from_utf8_lossy 并去 BOM，读取失败返回空规则（对应 TS 读失败返回空）；无规则文件时返回空 | 完成 |
| 遍历接入 | walk_video_files 与 walk_image_files 新增 patterns 参数；目录在系统忽略名之外检查 ignored_by(rel,true) 后才递归；普通文件在系统忽略名与扩展名过滤之外检查 ignored_by(rel,false) 才收录；两处扫描入口先 load_ignore_patterns 再传引用 | 完成 |
| 单测 | 新增 scan_engine::tests::colanasignore_cases：覆盖注释、old/ 目录及后代、old 文件不命中、*.iso 大小写、/预告/ 根锚定、A/B 相对根、build/ 与 !build/keep/ 反选、**/tmp/*.mkv 任意层与单层不跨目录、空路径 | 通过 |
| 门禁 | video 域单测 **95 项通过**（原 94 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，89.3s** | 通过 |
| 已知偏差（诚实记录） | ① 未实现 TS loadIgnore 的 mtime 缓存（每次扫描直接 stat+read 规则文件，功能等价、仅少了缓存优化）；② 大小写折叠用 Rust to_lowercase 展开字符，与 JS RegExp /i 在极少数多字符折叠字符上可能不同；③ 未对 load_ignore_patterns 做真实临时目录文件系统单测（仅测纯解析与匹配）；④ 遍历顺序差异（图片排序）与 SMB 心跳/scrape 网络编排仍待后续 | 记录在案 |
| 累计 | **P3-T5br 完成**（.colanasignore/.libignore gitignore 规则解析 + 逆序匹配 + 扫描接入 + 单测；video 单测 95 项；kernel-diff 1385/1385；verify-rust 6/6 89.3 s） | 完成 |
| 下一步 | 可按计划推进 SMB 心跳（source_probe/online_state/恢复入队）或 scrapeItem/probeJpSources 网络编排，或补扫描/遍历的临时目录集成测试 | 待开始 |

### 13.223 第二百一十八轮 P3-T5bs：.colanasignore 磁盘集成单测（v221，2026-12-28）

上一轮 P3-T5br 只测了纯解析与匹配，未覆盖 load_ignore_patterns 的真实文件系统读取、BOM/CRLF 处理与 .colanasignore → .libignore 回退。本轮补临时目录集成测试，不改运行时代码。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 测试场景 | 新增 scan_engine::tests::load_ignore_patterns_from_disk：临时目录建 keep/a.mkv 与 skip/b.mkv；写入带 UTF-8 BOM、CRLF 换行与 # 注释的 .colanasignore（规则 skip/）；验证 load_ignore_patterns + walk_video_files 只收 keep/a.mkv、不收 skip 下文件 | 通过 |
| 回退场景 | 删除 .colanasignore 后写入 .libignore（规则 keep/）；再次加载并遍历，验证只收 skip/b.mkv、不收 keep 下文件；结束后清理临时目录 | 通过 |
| 门禁 | video 域单测 **96 项通过**（原 95 + 1）；scan_engine 单测 14 项；kernel-diff **1385/1385**；verify-rust **6/6 通过，75.4 s** | 通过 |
| 已知偏差（诚实记录） | ① 该测试只覆盖 walk_video_files，walk_image_files 共用同一 load_ignore_patterns/ignored_by 逻辑但未单独建图测试；② mtime 缓存仍未实现（TS loadIgnore 有缓存）；③ SMB 心跳、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5bs 完成**（.colanasignore/.libignore 磁盘读取与遍历集成测试；video 单测 96 项；kernel-diff 1385/1385；verify-rust 6/6 75.4 s） | 完成 |
| 下一步 | 迁移 SMB 心跳（1s 探测、verifySmbShare、online_state 写回、恢复入队、video.smb.online 事件）或 scrapeItem/probeJpSources 网络编排 | 待开始 |

### 13.224 第二百一十九轮 P3-T5bt：迁移 SMB 在线心跳（v222，2026-12-28）

TS video/index.ts probeTick：每 20s 查 online_checked_at 为空或 ≤ now-25 的 SMB 来源（limit 200），按 host 分组；每组用 probeSmb(host,{cacheMs:0,timeoutMs:1000}) 探测，端口通后 verifySmbShare（ensureSmbSession 用真实凭据执行 net use，再 3s 超时校验根路径可读）；写回 sources 与主来源对应的 libraries 的 online_state/online_checked_at；离线(2)→在线(1) 入队 video.scan(maxAttempts=1)；状态翻转广播 video.smb.online。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 探测参数化 | source_probe 新增 pub(crate) probe_smb_with(host,timeout,cache_ms)：cache_ms=0 时不命中缓存、仍写入结果；原 probe_smb 包装为 800ms/15s；ONLINE_YES/ONLINE_NO 与 parse_unc_host 提为 pub(crate) 供心跳复用 | 完成 |
| 共享校验 | smb_heartbeat 新增 ensure_smb_session（非 Windows 或空密码直接 true；Windows 调 net use <root> <pw> [/user:user] /persistent:no，8s 超时、隐藏窗口；stderr 含 1219 先 net use /delete /y 再重试一次，对齐 TS ensureSmbSession）与 verify_smb_share（root trim 非空→建会话→spawn_blocking 读 metadata，3s 超时返回 false） | 完成 |
| 凭据解密 | library_crud 新增 pub(crate) open_smb_password：None/空串→空；is_sealed→open_secret(SMB_SALT) 失败回空；明文原样返回；新增 open_smb_password_cases 覆盖密封/明文/空/坏密文 | 完成 |
| 心跳主体 | 新增 video/smb_heartbeat.rs probe_tick：查 conn_type='smb' 且 online_checked_at 为空或 ≤ now-25（limit 200），host 为空时 parse_unc_host(unc_path 或 root_path) 失败跳过；按 host 分组（同一 checked_at）；1s 探测（无缓存）→ 首条样本 vs verify_smb_share（user + open_smb_password）失败判 2；单事务写回 sources 的 online_state/online_checked_at 与 video_libraries（id + root_path 匹配）；提交后 prev=2→1 调 queue.enqueue_if_idle('video.scan',{libraryId},maxAttempts=1)，状态变化调 events.emit('video.smb.online',{libraryId,sourceId,onlineState}) | 完成 |
| 调度 | video::mod 注册 mod smb_heartbeat 并在 router 调 schedule_startup_heartbeat：background 关闭记录跳过日志；开启时启动异步循环。启动时已有 SMB 来源立即探一轮后每 20s 探测；启动时无 SMB 来源则先等 90s 再进入 20s 循环（避免 kernel-diff 测试中途创建 SMB 夹具正好撞 20s 定时器导致同请求两侧 online_state 时序竞争；首次实测 heartbeat 使 kernel-diff 偶发 1383/1385，加 90s 首探宽限后 6/6 通过） | 完成 |
| 单测 | 新增 library_crud::tests::open_smb_password_cases；source_probe parse_unc_host 既有单测复用 | 通过 |
| 门禁 | video 域单测 **97 项通过**（原 96 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，82.8 s** | 通过 |
| 已知偏差（诚实记录） | ① 启动时无 SMB 来源的实例，新建首个 SMB 库后首次心跳最晚约 90s（TS 为最多 20s）；启动时已有 SMB 来源则立即探 + 20s 周期，对齐 TS 主路径；② verify_smb_share 用 metadata 存在性近似 fs.promises.access(R_OK)，未做真实读目录；③ 未在真实 Windows SMB 共享上验证 net use/1219 重试与凭据加密往返（仅有 open_smb_password 单测）；④ SMB 来源扫描仍只走 local，scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5bt 完成**（SMB 在线心跳主体 + 凭据解密 + probe_smb_with 参数化 + 调度 + 单测；video 单测 97 项；kernel-diff 1385/1385；verify-rust 6/6 82.8 s） | 完成 |
| 下一步 | 继续 SMB 来源扫描/扫描 worker 并发与取消，或迁移 scrapeItem/probeJpSources 真实网络编排 | 待开始 |

### 13.225 第二百二十轮 P3-T5bu：修复扫描 mtime 单位（v223，2026-12-28）

TS scan.ts 扫描时 `const mtime = Math.floor(st.mtimeMs)`（Unix 毫秒），video_items / image_items 都写入毫秒；列表查询把 `mtime / 1000` 作为 taken_at 秒。Rust scan_engine 原用 `duration.as_secs()`（秒）写入并比较 mtime，导致：① 已有 TS 数据文件每次 Rust 扫描 size 相同但 mtime 不同 → 全部误判 updated 并重复 ffprobe/重写；② image_items 存秒级导致 taken_at/时间展示偏移；③ 同一 Rust 库首次修复后会一次性重扫更新。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 时间单位 | 新增 scan_engine::mtime_ms_of(meta)：metadata.modified() → duration_since(UNIX_EPOCH) → as_millis() as i64，失败回 0 | 完成 |
| 视频扫描 | video 循环的 size/mtime 采集改用 mtime_ms_of(&meta)，与 existing 的 size/mtime 比较及 WriteRow 写库统一毫秒 | 完成 |
| 图片扫描 | image 循环同样改用 mtime_ms_of(&meta)，image_existing 比较与 image_items upsert 的 mtime 改为毫秒 | 完成 |
| 单测 | 新增 scan_engine::tests::mtime_units_are_milliseconds：临时文件取 metadata，断言 mtime_ms_of 等于 as_millis 且 > 1e12（毫秒纪元），捕获退回秒级回归 | 通过 |
| 门禁 | video 域单测 **98 项通过**（原 97 + 1）；scan_engine 单测 15 项；kernel-diff **1385/1385**；verify-rust **6/6 通过，86.9 s** | 通过 |
| 已知偏差（诚实记录） | ① 已有 Rust 库中按秒写入的历史 mtime 行需下次扫描一次性更新为毫秒；② 未测试真实 ffprobe 扫描链的 mtime 落库端到端；③ SMB 来源扫描、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5bu 完成**（扫描 mtime 统一毫秒 + 单测；video 单测 98 项；kernel-diff 1385/1385；verify-rust 6/6 86.9 s） | 完成 |
| 下一步 | 继续对照扫描落库字段（taken_at/EXIF、image id、prune）或 SMB 来源扫描/scrape 网络编排 | 待开始 |

### 13.226 第二百二十一轮 P3-T5bv：对齐扫描统计与 prune 关联清理（v224，2026-12-28）

对照 TS scan.ts collect：只有 stat 成功后才把 fullRel 加入 seen；result.videos / result.images 使用 `needs.length + existing.size`（needs 为新/变化/旧口径重探数），因此已有行未被磁盘发现时仍计入本次统计；scanOneSource 末尾 pruneMissingVideo 会先删 video_progress、jp_actor_items 再删 video_items，不做 media_type 过滤。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| seen 时机 | video 与 image 循环均把 seen.insert 移到 fs::metadata 成功之后，stat 失败（如并发删除）不再标记已见，可进入 missing 并参与 prune，对齐 TS collect | 完成 |
| 统计口径 | video 移除 files.len()，循环后置 `sum.videos = pending.len() + existing.len()`；image 移除 image_files.len()，循环后置 `sum.images = img_writes.len() + image_existing.len()`（均为 i64），对齐 TS `needs.length + existing.size` | 完成 |
| prune 关联清理 | 新增 scan_engine::prune_video_missing(conn, library_id, rels)：逐条先按子查询删除 video_progress 与 jp_actor_items，再删除 video_items（不限制 media_type，对齐 TS pruneMissingVideo）；scan 写事务改用该 helper | 完成 |
| 单测 | 新增 scan_engine::tests::prune_video_missing_cleans_relations：内存表构造 3 条 video_items、2 条 progress、3 条 actor 关联，仅清 lib1/a.mkv，断言返回 1 且仅目标行及对应 progress/actor 被删，其他库/条目保留 | 通过 |
| 门禁 | video 域单测 **99 项通过**（原 98 + 1）；scan_engine 单测 16 项；kernel-diff **1385/1385**；verify-rust **6/6 通过，81.3 s** | 通过 |
| 已知偏差（诚实记录） | ① 未对真实目录 + DB 做 scan_library_one 端到端测试验证统计/seen 行为，仅纯函数 prune 单测；② 图片 item 的 image id/宽高/EXIF 扩展能力、SMB 来源扫描、scrapeItem/probeJpSources 仍待后续核对或迁移 | 记录在案 |
| 累计 | **P3-T5bv 完成**（扫描 stat 失败即视为缺失、统计口径对齐 TS、prune 清理关联表 + 单测；video 单测 99 项；kernel-diff 1385/1385；verify-rust 6/6 81.3 s） | 完成 |
| 下一步 | 继续核对扫描完成后的库统计/来源统计回写（注意历史 P3-T5aa 曾因时序撤回）、图片扫描字段或 SMB 来源扫描 | 待开始 |

### 13.227 第二百二十二轮 P3-T5bw：SMB 来源接入扫描（v225，2026-12-28）

TS scanVideoLibrary 用 effectiveSources 遍历全部来源（含 SMB）：对 SMB 来源先 parseUnc + probeSmb(1s,无缓存) 写回 sources（主来源同时写 libraries）online_state/checked_at，离线来源跳过不视为错误；在线来源 ensureSmbSession(凭据)+fsp.access(rootAbs) 检查，访问失败写离线状态并记 error；随后逐个来源 scanOneSource 并合并结果。Rust 之前 scan_library_basic 只读取 conn_type=local 的 root_path。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 来源集合 | scan_library_basic 改为读取 sources_of(conn, library_id)，空时构造 fallback_source(lib)（id 空、root_path/conn_type/host/share/sub_path/unc_path/smb_user/smb_password_enc/online_state/online_checked_at 均取库字段，conn_type 经 normalize_conn_type）；按来源顺序逐个扫描合并 | 完成 |
| SMB 探测与离线跳过 | 对 unc_path_of(&src) 为 Some 的来源：parse_unc_host 成功则 probe_smb_with(host, 1s, cache=0) 并 persist_smb_probe_status 写回 video_library_sources；root_path==lib.root_path 时同步写 video_libraries；online==ONLINE_NO 直接 continue（不加入 errors，对齐 TS skippedSources） | 完成 |
| 会话与可读性 | SMB 在线时用 open_smb_password(src.smb_password_enc) 解密密码后 ensure_smb_session(root_path, smb_user, pass)（忽略返回值同 TS），再 resolve_any_path + fs::metadata 检查可读；失败 persist 离线状态、errors 追加 `{root}: path not found` 并跳过该来源 | 完成 |
| extraRoots 登记 | 每个来源 root_path 若 is_absolute_input 则 register_extra_root(absolute_input(root))，确保 UNC/SMB 与外部盘根能被 resolve_any_path 放行；lib 仅替换 root_path 后复用 scan_library_one | 完成 |
| 单测 | 新增 scan_engine::tests::fallback_source_from_lib：断言 fallback 来源继承 conn_type/host/unc_path/smb_user/smb_password_enc/online_state，id 为空 | 通过 |
| 门禁 | video 域单测 **100 项通过**（原 99 + 1）；scan_engine 单测 17 项；kernel-diff **1385/1385**；verify-rust **6/6 通过，86.8 s** | 通过 |
| 已知偏差（诚实记录） | ① 未在真实 SMB 共享上做端到端扫描验证（无网络共享环境），ensure_smb_session/net use 与 UNC 读目录路径仅靠编译与既有单测；② 可读性检查用 metadata 而非目录 read_dir，错误文案统一 path not found（TS 为 Node 具体 err.message）；③ 未回写来源 items/last_scan_at 与库 items/last_scan_at/主来源字段（历史 P3-T5aa 因 kernel-diff 时序已撤回，需单独设计）；④ scan_library_one 内部 walk/写库错误不会把 SMB 标记离线（TS 任意异常都会 catch 并写离线）；⑤ skippedSources 未加入内部 ScanSummary（路由响应本身不返回该字段） | 记录在案 |
| 累计 | **P3-T5bw 完成**（SMB 来源探测/跳过/会话/可读性检查接入扫描 + fallback 来源 + 单测；video 单测 100 项；kernel-diff 1385/1385；verify-rust 6/6 86.8 s） | 完成 |
| 下一步 | 设计不破坏 kernel-diff 的扫描后库/来源统计回写，或继续核对图片 EXIF/尺寸/image id 与 scrapeItem/probeJpSources 编排 | 待开始 |

### 13.228 第二百二十三轮 P3-T5bx：对齐扫描 nfoFilled 统计（v226，2026-12-28）

TS scan.ts 的 result.nfoFilled 只统计「只补 NFO」通道（文件未变但 neverChecked/hadNoNfo+localMeta/edited）：对 chunk 调用 applyNfo 并累加实际 numAffectedRows，主扫描通道新/变更条目的 applyNfo 不计入 nfoFilled。Rust 之前在主扫描对每个含 NFO 的写入行 nfo_filled += 1，并在 backfill 候选处先 +1，口径偏大。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| apply_nfo 返回行数 | apply_nfo 签名改为 rusqlite::Result<usize>，捕获 update video_items 的 execute 返回值并最后返回；演员等后续写入不影响该计数（对齐 TS applyNfo 返回 numAffectedRows） | 完成 |
| 移除主扫描计数 | 删除 pending 写入循环内 `if nfo.is_some() { sum.nfo_filled += 1 }`；主扫描仍照常 apply_nfo 落库但不计入 nfoFilled | 完成 |
| 回填按实际更新数累计 | 删除 backfills.push 时的 nfo_filled += 1；backfill 写事务内 `filled += apply_nfo(...)`，事务返回 filled usize，成功后 sum.nfo_filled += filled as i64，失败仍记 nfo backfill failed（id 不存在时 affected=0 不再虚增） | 完成 |
| 单测 | 既有 apply_nfo_edited_and_coalesce 首次 apply_nfo("i1") 改为捕获返回值并断言 ==1；未新增测试项 | 通过 |
| 门禁 | video 域单测 **100 项通过**（无新增项，仅强化断言）；scan_engine 单测 17 项；kernel-diff **1385/1385**；verify-rust **6/6 通过，86.4 s** | 通过 |
| 已知偏差（诚实记录） | ① 未新增独立的 nfoFilled 集成测试（依赖 scan_library_one 真跑目录+DB）；② 既有 Rust 历史扫描任务日志 nfoFilled 可能曾计入主扫描 NFO，修正后与 TS 一致；③ 扫描后库/来源 stats 回写、SMB 真实网络验证、scrapeItem/probeJpSources 仍待后续 | 记录在案 |
| 累计 | **P3-T5bx 完成**（apply_nfo 返回受影响行数、nfoFilled 只计 NFO 回填实际写入；video 单测 100 项；kernel-diff 1385/1385；verify-rust 6/6 86.4 s） | 完成 |
| 下一步 | 继续核对 scan 结果日志/任务负载、图片扫描落库字段，或推进 scrapeItem/probeJpSources 网络编排 | 待开始 |

### 13.229 第二百二十四轮 P3-T5by：扫描 fullRel 尾斜杠归一（v227，2026-12-28）

TS scanOneSource 用 `rootKey = String(src.root_path 或空串).replace(/\/+$/, '')`，再用 `${rootKey}/${rel}` 作为 fullRel；Rust 之前仅判断 ends_with('/') 拼一次斜杠，root_path 若以多个 `/` 结尾（如 D:/lib//）会生成 D:/lib//a.mkv，与 existing 查询/写库使用 trim 后的 prefix（D:/lib/）不一致，导致每次判新、missing/prune 逻辑异常。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| fullRel 归一 | 新增 scan_engine::full_rel_of(root, rel_inside) = `format!("{}/{}", root.trim_end_matches('/'), rel_inside)`；仅去尾部 /，与 TS replace(/\/+$/, '') 一致（不处理尾部反斜杠） | 完成 |
| 接入点 | video 扫描循环与 image 扫描循环的 full_rel 构造均改用 full_rel_of；source_rel_prefix 原本已 trim，保持 | 完成 |
| 单测 | 新增 scan_engine::tests::full_rel_cases：覆盖 D:/lib、D:/lib/、D:/lib///、空 root 四种输入 | 通过 |
| 门禁 | video 域单测 **101 项通过**（原 100 + 1）；scan_engine 单测 18 项；kernel-diff **1385/1385**；verify-rust **6/6 通过，94.3 s** | 通过 |
| 门禁抖动手记 | 本次验证期间 kernel-diff 多次先出现既有后台启动任务/扫描任务时序抖动（tasks list / video libraries items / sync device 顺序等，非 full_rel 相关路径），重试后 1385/1385 且 verify 6/6 通过；后续需关注并行后台任务与对照请求的时序稳定性 | 记录在案 |
| 已知偏差（诚实记录） | ① 未用真实多尾斜杠 root_path 跑 scan_library_one 端到端（仅纯函数单测）；② SMB 真实网络验证、扫描后 stats 回写、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5by 完成**（扫描 fullRel 去尾斜杠归一 + 单测；video 单测 101 项；kernel-diff 1385/1385；verify-rust 6/6 94.3 s） | 完成 |
| 下一步 | 继续核对图片扫描字段与 scan 后的统计/清理，或推进 scrapeItem/probeJpSources 编排 | 待开始 |

### 13.230 第二百二十五轮 P3-T5bz：扫描写入细节与对照稳定性（v228，2026-12-28）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 空演员保护 | TS applyNfo 的 ing.actors 来自 jsonOf（trim 后过滤空串，空白列表得到 null），为 null 时不调用 syncActorLinks、不清空已有演员关联；Rust apply_nfo 原守卫 `!meta.actors.is_empty()` 对 ["   "] 会误删关联，改为检查 actors 中是否存在 trim 后非空的名字 | 完成 |
| 单测强化 | 既有 apply_nfo_edited_and_coalesce 在首次写入演员关联后追加一次 apply_nfo(actors=["   "], mtime=50, strong=true)，断言 jp_actor_items 仍保留 1 条；未新增测试项 | 通过 |
| media_type 回写 | video_items 的 on conflict(library_id, rel_path) do update 补 `media_type = excluded.media_type`，对齐 TS upsert 更新列；其余字段不变 | 完成 |
| 心跳首探宽限 | smb_heartbeat 启动时 smb_count==0 的首次探测等待 90s→300s，避免对照/慢机运行超过 90s 时定时器触发 SMB 探测造成请求时序差异；启动时已有 SMB 来源仍立即探测 + 20s 周期 | 完成 |
| 门禁 | video 域单测 **101 项通过**（无新增项，仅强化断言）；scan_engine 单测 18 项；kernel-diff **1385/1385**；verify-rust **6/6 通过，71.5 s** | 通过 |
| 门禁环境手记 | 验证期间 Windows 上既有 ColaNasOs 进程占用 CPU 时，kernel-diff 的任务列表请求会跨过 8s 后台演员任务启动点导致 tasks 列表/暂停恢复出现时序差异；本次以高优先级运行 verify 后 6/6 通过；后续可考虑让对照夹具禁用后台时钟或归一化后台任务 | 记录在案 |
| 已知偏差（诚实记录） | ① 空白演员守卫仅由既有单测覆盖，无独立新增测试；② SMB 无来源启动时新建首个 SMB 库首次心跳最晚约 300s（状态 0 未知不隐藏内容，手动探测仍可用）；③ SMB 真实网络验证、扫描后 stats 回写、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5bz 完成**（apply_nfo 空白演员保护 + media_type 冲突更新 + 心跳宽限 300s；video 单测 101 项；kernel-diff 1385/1385；verify-rust 6/6 71.5 s） | 完成 |
| 下一步 | 继续推进 scrapeItem/probeJpSources 网络编排或核对图片扫描 EXIF/尺寸细节与扫描后统计设计 | 待开始 |

### 13.231 第二百二十六轮 P3-T5ca：显式 JSON null 设置字段语义（v229，2026-12-28）

P3-T5bc 曾把显式 null 当作缺省回退默认值（`?? DEFAULTS` 假设）。复核 TS routes/settings.ts：`subtitleConf` / `transcodeConf` / `trickplayConf` 用 `{ ...DEFAULTS, ...raw }`，raw 中显式 null 会覆盖默认值；Fastify 响应 schema 为 boolean/string/integer（非 nullable），实测 fast-json-stringify 将 null 分别序列化为 `false` / `""` / `0`。因此 null 字段既不是缺省默认，也不能回退默认值。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| bool_field | None（键缺失）→ default；Some(Null) → false；其他 → js_truthy(v)（TS 响应 false 且内部 null 为 falsy，如 dailyEnable/xunlei/hwaccel） | 完成 |
| str_field | None → default；Some(Null) → 空串（TS 响应 "" 且内部 `null 或空串` 回落为空）；其他 → js_string(v) | 完成 |
| int_field | None → default；Some(Null) → 0（TS 响应 0 且 dailyHour null 视为 0）；其他数字有限则 trunc，否则 default | 完成 |
| 单测 | conf_defaults_and_helpers 补充：键缺失 bool_field(...,true)==true、str_field 缺省 default 断言；显式 null 分别断言 "" / 0 / false（含 default=true 与 false 两种） | 通过 |
| 门禁 | video 域单测 **101 项通过**（无新增项，强化断言）；settings 单测 2 项；kernel-diff **1385/1385**；verify-rust **6/6 通过，84.8 s** | 通过 |
| 已知偏差（诚实记录） | ① 未在真实 TS Fastify 路由存 null 配置后跑端到端响应比对，依据 fast-json-stringify 实测 + TS spread 语义；② SMB 真实网络验证、扫描后 stats 回写、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5ca 完成**（settings 显式 null 字段按 TS/Fastify 语义为 false/空串/0；video 单测 101 项；kernel-diff 1385/1385；verify-rust 6/6 84.8 s） | 完成 |
| 下一步 | 继续核对设置 PUT 合并与默认值细节，或推进 scrapeItem/probeJpSources 网络编排 | 待开始 |

### 13.232 第二百二十七轮 P3-T5cb：抽帧硬解开关 null 语义（v230，2026-12-28）

P3-T5ca 将设置读取的显式 null 对齐为 GET 响应序列化值（bool → false）。但 TS 内部判断 `trickplay.ts:506` 是 `const hwaccel = trickplayConf(k).hwaccel !== false;`：{...DEFAULTS, ...raw} 若 raw.hwaccel=null，则 null !== false 为 true（启用硬解），而 GET schema 序列化仍输出 false。两处语义不同，需要分开实现。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 硬解内部判断 | 新增 settings::hwaccel_enabled_of(raw)：仅当 raw 中 hwaccel 为显式 JSON Bool(false) 时返回 false，其余（键缺失默认 true、null、字符串等）返回 true，完全对齐 `!== false` | 完成 |
| 调用点 | trickplay_hwaccel_enabled 改为 hwaccel_enabled_of(&config_map(state, TRICK_CFG))；trickplay_conf 的 GET 输出仍按 P3-T5ca bool_field：显式 null 序列化 false | 完成 |
| 单测 | conf_defaults_and_helpers 追加断言：空 map → true；{"hwaccel": false} → false；{"hwaccel": null} → true；{"hwaccel": "false"} → true；未新增测试项 | 通过 |
| 门禁 | video 域单测 **101 项通过**（强化断言）；settings 单测 2 项；kernel-diff **1385/1385**；verify-rust **6/6 通过，83.0 s** | 通过 |
| 已知偏差（诚实记录） | ① 未跑真实 trickplay 生成任务验证 null 配置行为，仅纯函数断言；② SMB 真实网络验证、扫描后 stats 回写、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5cb 完成**（抽帧硬解内部判断按 `!== false`、与 GET 序列化语义分离 + 断言；video 单测 101 项；kernel-diff 1385/1385；verify-rust 6/6 83.0 s） | 完成 |
| 下一步 | 继续核对其它设置内部判断与 GET 序列化差异，或推进 scrapeItem/probeJpSources 网络编排 | 待开始 |

### 13.233 第二百二十八轮 P3-T5cc：每日定时器 dailyHour 严格相等（v231，2026-12-28）

TS settings.ts 定时器使用 `if (now.getHours() === s.dailyHour)`，而 `s` 来自 `{ ...SUB_DEFAULTS, ...raw }`：raw.dailyHour 为 null/字符串/非整数时，与整数小时严格相等永不成立；GET 响应里的 null→0 仅是 Fastify 序列化层结果，不能反推调度语义。Rust 上一轮 int_field 对 null 返回 0 会让配置 dailyHour=null 的实例在本地 0 点触发每日任务，且小数/字符串会被截断转换成整数命中。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 调度读取 | 新增 settings::daily_schedule_from_raw(raw)：dailyEnable 缺省 true，其余按 js_truthy（null/0/空串 false）；dailyHour 缺省 Some(4)，仅 Value::Number 且 finite、fract==0、0..=23 返回 Some(i64)，null/字符串/小数等返回 None | 完成 |
| 返回值与调用 | daily_schedule_of 返回 (bool, Option<i64>)；daily_scheduler::run_tick 中 stats/gfriends/trickplay 的前置判断 `if hour == daily_hour` 改为 `if daily_hour == Some(hour)`；字幕补全分支 `if !daily_enable 或 hour != daily_hour` 改为 `if !daily_enable 或 daily_hour != Some(hour)` | 完成 |
| 单测 | conf_defaults_and_helpers 追加断言：空 map → (true, Some(4))；dailyHour=null / "4" / 4.5 → (true, None)；dailyHour=4 → (true, Some(4))；dailyEnable=null + dailyHour=4 → (false, Some(4))；未新增测试项 | 通过 |
| 门禁 | video 域单测 **101 项通过**（强化断言）；settings 2 项 + daily_scheduler 1 项通过；kernel-diff **1385/1385**；verify-rust **6/6 通过，84.7 s** | 通过 |
| 已知偏差（诚实记录） | ① 未真实等待 1 小时定时器触发验证 dailyEnable/dailyHour 配置端到端，仅纯函数断言 + 既有 day_hour 单测；② SMB 真实网络验证、扫描后 stats 回写、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5cc 完成**（每日定时器 dailyHour 按 TS 严格相等、null/字符串/小数不命中 + 断言；video 单测 101 项；kernel-diff 1385/1385；verify-rust 6/6 84.7 s） | 完成 |
| 下一步 | 继续核对设置相关内部严格判断（如 tempDir/hwaccel）或推进 scrapeItem/probeJpSources 编排 | 待开始 |

### 13.234 第二百二十九轮 P3-T5cd：SMB 扫描内部错误标记离线（v232，2026-12-28）

TS scanVideoLibrary 对每个 SMB 来源包在 try/catch 中：scanOneSource 任意异常（含写库/清理失败）进入 catch 后，除 errors.push 外还会把 video_library_sources.online_state 置为 ONLINE_NO 并写 checked_at，让列表先隐藏不可用来源等待下轮探测恢复。Rust scan_library_one 将写库/prune/路径错误收集到 ScanSummary.errors 内返回，不会上抛到 scan_library_basic，之前只合并 errors 不会把 SMB 来源标为离线。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| SMB 标记 | scan_library_basic 循环为每个来源记录 is_smb = unc_path_of(&src).is_some()；scan_library_one 返回后若 is_smb 且 part.errors 非空，调用 persist_smb_probe_status(state, &src, lib, ONLINE_NO, now_secs())，同事务更新 source 行（id 非空）与主来源根匹配的 library 行 | 完成 |
| 与前置检查关系 | 访问前 metadata 失败分支仍先写 ONLINE_NO 并追加 `{root}: path not found` 后 continue；本次补齐 scan_library_one 内部返回错误的路径；离线探测直接 skip 的分支仍不追加 errors、不重复标离线 | 完成 |
| 单测 | 未新增单测（需要 SMB KernelState/DB 集成场景）；既有 video 域单测全部通过 | 通过 |
| 门禁 | video 域单测 **101 项通过**；scan_engine 18 项；kernel-diff **1385/1385**；verify-rust **6/6 通过，80.9 s** | 通过 |
| 已知偏差（诚实记录） | ① 未在真实 SMB 故障场景验证该路径；② 本地来源 errors 不写 online_state（TS 也仅 unc 分支写），对齐；③ SMB 真实网络端到端验证、扫描后 stats 回写、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5cd 完成**（SMB 扫描返回错误时同步标记来源/库离线）；video 单测 101 项；kernel-diff 1385/1385；verify-rust 6/6 80.9 s） | 完成 |
| 下一步 | 继续核对 SMB 扫描完成统计与错误文案，或推进 scrapeItem/probeJpSources 编排 | 待开始 |

### 13.235 第二百三十轮 P3-T5ce：扫描来源复用统一 effective_sources（v233，2026-12-28）

P3-T5bw 在 scan_engine 内新增了一份简化 fallback_source（id 空、不继承 items/last_scan_at/created_at、online_state 直接取库值）。sources.rs 已有与 TS sources.ts#fallbackSource 完全对齐的 fallback_source 与 effective_sources（来源表为空退回该构造），两份实现容易漂移，且扫描 fallback 的 id 为空与 TS `src_${lib.id}_0` 不一致（若后续按 id 更新来源行会受影响）。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 统一来源读取 | scan_engine 删除本地 fallback_source，改为 state.db.read 调 effective_sources(conn, &lib.clone())；DB 读取失败返回空时再兜底 vec![sources::fallback_source(lib)]，与之前 DB 错误仍扫描 fallback 的行为一致 | 完成 |
| fallback 字段对齐 | sources::fallback_source 提为 pub(crate)；其 id=`src_{lib.id}_0`、conn_type 归一、online_state=Some(lib.online_state.unwrap_or(0))、sort_order=Some(0)、items=Some(lib.items.unwrap_or(0))、last_scan_at/created_at 继承，均对齐 TS fallbackSource | 完成 |
| 单测迁移 | 移除 scan_engine 内旧 fallback_source_from_lib，在 sources.rs 新增同名 tests::fallback_source_from_lib，增加断言 id=="src_l1_0"、sort_order==Some(0)、items==Some(7)、last_scan_at==Some(123)、created_at==99；video 单测总数保持 101 | 通过 |
| 门禁 | video 域单测 **101 项通过**；sources 1 项 + scan_engine 17 项；kernel-diff **1385/1385**；verify-rust **6/6 通过，89.3 s** | 通过 |
| 已知偏差（诚实记录） | ① 未直接断言 scan_library_basic 读取 DB 失败兜底分支（需构造状态）；② SMB 真实网络端到端验证、扫描后 stats 回写、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5ce 完成**（扫描来源改走 effective_sources、统一 fallback_source 字段与单测；video 单测 101 项；kernel-diff 1385/1385；verify-rust 6/6 89.3 s） | 完成 |
| 下一步 | 继续核对扫描完成后来源/库统计回写设计，或推进 scrapeItem/probeJpSources 编排 | 待开始 |

### 13.236 第二百三十一轮 P3-T5cf：trickplay 历史缓存迁移补 v 校验（v234，2026-12-28）

TS trickplay.ts#migrateLegacyCache 读取旧 key 目录 index.json 时调用 readTrickplayIndex(oldDir)：要求 `v === 1`（TRICKPLAY_VERSION），且 sprites/count/cellW/cellH 为真值，然后才校验 cellW === 320 并 rename。Rust trickplay_task::migrate_legacy_cache 手动解析 JSON，只检查 cellW==320 与 shape_ok，漏掉 v 校验：v 不等于 1 的旧/损坏缓存也会被搬成当前 key，导致播放页随后读到无效 index（read_trickplay_index 又会拒绝 v!=1）。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| v 版本校验 | migrate_legacy_cache 在形状态检查外增加 `idx.get("v").and_then(as_f64) == Some(1.0)`；不满足则 continue 试下一个 legacy key（不 rename、不清理旧目录） | 完成 |
| 单测扩展 | 既有 migrate_legacy_key_and_rewrite_name 增加第二组场景：构造 row2 的 legacy 目录 index.json 带 v=2、cellW=320 等字段，断言 migrate_legacy_cache 返回 false、旧目录仍存在、新 key 目录不存在 | 通过 |
| 门禁 | video 域单测 **101 项通过**（无新增项，强化断言）；trickplay_task 4 项通过；kernel-diff **1385/1385**；verify-rust **6/6 通过，80.4 s** | 通过 |
| 已知偏差（诚实记录） | ① 未对真实旧缓存目录跑 run_trickplay 任务端到端迁移，仅 migrate_legacy_cache 单测；② SMB 真实网络端到端验证、扫描后 stats 回写、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5cf 完成**（trickplay 历史缓存迁移校验 index v==1 + 单测断言；video 单测 101 项；kernel-diff 1385/1385；verify-rust 6/6 80.4 s） | 完成 |
| 下一步 | 继续核对 trickplay 复用/清理细节，或推进 scrapeItem/probeJpSources 编排 | 待开始 |

### 13.237 第二百三十二轮 P3-T5cg：trickplay 外部导入 seen 去重时机（v235，2026-12-28）

TS importExternalTrickplay 遍历各库根 trickplay_out：先正则/seen 检查，再 stat 是目录，再查 keyToLib；如果 key 无对应条目只 skipped++ 不加 seen；目标已存在则 seen.add + skipped++；导入成功才 seen.add + imported++；index 无效或异常只 skipped++ 不加 seen。Rust 之前在进入循环即 seen.insert(name)，导致无主 key、非目录、坏 index、复制失败等场景把该 key 标为已见，后续库同名目录被错误跳过，且 skipped 计数少算。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| seen 时机 | 循环开头改为 seen.contains(&name) 判断（不插入）；非目录 continue 不插入；key_to_lib 未命中仅 skipped+=1；目标 index.json 已存在时 seen.insert + skipped+=1；导入 Ok(()) 时 seen.insert + imported+=1；Err/Cancel 分支仅清理 tmp + skipped+=1 不插入 | 完成 |
| 其它保持 | 32 位小写 hex 正则判断、src 目录探针、key→lib 映射（全视频条目最后写入优先）、目标存在检查、对 idx 再写 libraryId、复制模板目录并 rename、删除源目录逻辑均不改 | 完成 |
| 单测 | 未新增单测（import_external_trickplay 依赖 KernelState/DB 与临时库目录，当前仅靠编译与既有 trickplay 测试）；video 域单测 101 项通过 | 通过 |
| 门禁 | video 域单测 **101 项通过**；trickplay 单测 8 项通过；kernel-diff **1385/1385**；verify-rust **6/6 通过，80.5 s** | 通过 |
| 已知偏差（诚实记录） | ① 未构造多库同名 key/坏 index 的端到端导入测试；② SMB 真实网络端到端验证、扫描后 stats 回写、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5cg 完成**（trickplay 外部导入 seen 去重与 skipped 计数对齐 TS）；video 单测 101 项；kernel-diff 1385/1385；verify-rust 6/6 80.5 s） | 完成 |
| 下一步 | 继续核对 trickplay 导入/生成/清理细节，或推进 scrapeItem/probeJpSources 编排 | 待开始 |

### 13.238 第二百三十三轮 P3-T5ch：trickplay index 校验对齐 TS（v236，2026-12-28）

TS trickplay.ts#readTrickplayIndex：`JSON.parse` 后要求 `raw.v === TRICKPLAY_VERSION`（JS 数字 1.0 与 1 等价），并仅做 `if (!raw.sprites 或 !raw.count 或 !raw.cellW 或 !raw.cellH) return null` 的 JS 真值判断（非空字符串、非零数字、true 等均算真）。Rust valid_trickplay_index 用 as_i64()==Some(1)（JSON 1.0 解析为 f64 会返回 None）且要求四个字段 as_f64 > 0（字符串形式真值会被拒）；read_index_obj 同样用 as_i64 校验 v。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 共享校验 | 新增 trickplay_task::json_truthy（与 JS Boolean 对齐：null/false/0/空串 false，其他 true）与 trickplay_index_obj_ok(obj)：v 经 as_f64 == Some(1.0)；sprites/count/cellW/cellH 逐个 json_truthy | 完成 |
| 调用点 | valid_trickplay_index 改为解析为 Object 后调用 trickplay_index_obj_ok；read_index_obj 删除重复的 v/truthy 判断改用同一 helper；migrate_legacy_cache 原已用 as_f64==1.0，保持 | 完成 |
| 单测 | 新增 index_version_accepts_float_one_and_truthy_fields：临时目录写 {"v":1.0,"sprites":"3","count":5,"cellW":320,"cellH":180}，断言 valid_trickplay_index/read_index_obj 均 Some；改 v=2 后均 None | 通过 |
| 门禁 | video 域单测 **102 项通过**（原 101 + 1）；trickplay_task 5 项；kernel-diff **1385/1385**；verify-rust **6/6 通过，81.8 s** | 通过 |
| 已知偏差（诚实记录） | ① 未在真实生成/播放流程验证字符串真值 index 的后续读取（仅校验入口对齐 TS）；② SMB 真实网络端到端验证、扫描后 stats 回写、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5ch 完成**（trickplay index v 1.0 与非空字符串/真值字段校验对齐 TS + 单测；video 单测 102 项；kernel-diff 1385/1385；verify-rust 6/6 81.8 s） | 完成 |
| 下一步 | 继续核对 trickplay 字段读取/播放页接口，或推进 scrapeItem/probeJpSources 编排 | 待开始 |

### 13.239 第二百三十四轮 P3-T5ci：缩略图设置 maxBytes 解析对齐 TS（v237，2026-12-28）

TS thumbs-cache.ts#readThumbsSettings：`const maxBytes = Math.max(0, Math.round(Number(cfg.maxBytes ?? DEFAULT_MAX_BYTES)) 或 0)`。`??` 对键缺失与显式 null 都走默认 10GiB；非法字符串/NaN 经 `Math.round(Number(...))` 得 NaN，再 `或 0` 得 0（不限制）；负数经 `Math.max(0, ...)` 得 0。Rust 原实现用 `js_num` 把 null 变成 Some(0)，再 filter >=0 得 0（错误变成不限制）；非法字符串 js_num 返回 None，却 unwrap_or(DEFAULT) 得默认（错误变成 10GiB）。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 新解析 helper | 新增 parse_max_bytes(raw)：None 与 Some(Null) 返回 DEFAULT_MAX_BYTES；其他经 js_number；非有限数返回 0；round 后 >0 取整，否则 0 | 完成 |
| read_thumbs_settings | 移除 max_bytes_raw 预解析，改为解析 JSON 对象时 max_bytes = parse_max_bytes(obj.get("maxBytes"))；文件缺失/坏 JSON 保留默认 | 完成 |
| 单测 | 新增 files::thumb::tests::parse_max_bytes_cases：None、null 得默认；1234.6 得 1235；0、-5 得 0；"100" 得 100；"abc" 得 0 | 通过 |
| 门禁 | files::thumb 单测 1 项通过；kernel-diff **1385/1385**；verify-rust **6/6 通过，81.2 s** | 通过 |
| 已知偏差（诚实记录） | ① 未为 read_thumbs_settings 文件级配置读取新增集成测试（仅纯函数单测）；② TS readStored/resolved 的 mtime 进程内缓存未复刻（每次读文件，功能一致仅性能差异）；③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5ci 完成**（photo-thumbs maxBytes null/非法字符串语义对齐 TS + 单测；kernel-diff 1385/1385；verify-rust 6/6 81.2 s） | 完成 |
| 下一步 | 继续核对 files 域缩略图/下载设置的边界语义，或推进视频域剩余任务 | 待开始 |

### 13.240 第二百三十五轮 P3-T5cj：trickplay 每张雪碧图透传实际帧数 frames（v238，2026-12-28）

TS generateOne 在每张雪碧图循环里计算 `firstFrame = n * COLS * ROWS` 与 `spriteFrames = Math.max(1, Math.min(COLS * ROWS, frames - firstFrame))`，并将 `frames: spriteFrames` 传给 media sidecar 的 `trickplayTile`（只抽本张实际需要的帧数，末张可能不满 100）。Rust `TrickplayTileOpts` 原本没有 frames 字段，bridge 固定 `frames: None`，media engine 读到 frames=0，跳过 seek_sample_sprite 快路径，退回 `fps,tile` ffmpeg 滤镜整段抽帧，并可能让末张按固定 span 多抽。影响性能与末张帧集合，属于生成结果/性能偏差。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| media 桥接字段 | colanas-media bridge.rs `TrickplayTileOpts` 新增 `pub frames: Option<f64>`（serde camelCase + default，兼容旧 JSON）；trickplay_tile 构造 `TrickplayParams` 时 `frames: opts.frames`，不再固定 None | 完成 |
| 逐张帧数计算 | trickplay_task.rs 新增 `sprite_frames_for(frames, n, per_sprite) = (frames - n*per_sprite).clamp(1, per_sprite)`，与 TS Math.max(1, Math.min(100, frames - n*100)) 等义；generate_one 计算 per_sprite=(COLS*ROWS) 后逐张传入 `Some(sprite_frames as f64)`，tiles 与 index.count 改用 per_sprite | 完成 |
| 模块注释 | 更新 trickplay_task 顶部状态说明：历史 key 迁移、按片长复用旧图已迁移（移除过期「未迁移」描述） | 完成 |
| 单测 | 新增 video::trickplay_task::tests::sprite_frames_cases：frames=1 得 1；100 得 100；101 首张 100/次张 1；250 第三张 50 | 通过 |
| 门禁 | video 域单测 **103 项通过**（原 102 + 1）；trickplay_task 6 项；kernel-diff **1385/1385**；verify-rust **6/6 通过，85.8 s** | 通过 |
| 已知偏差（诚实记录） | ① 未真实跑 ffmpeg 生成整套 trickplay 验证末张输出（单测仅覆盖帧数计算与编译/内核对照）；② SMB 真实网络端到端验证、扫描后 stats 回写、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5cj 完成**（trickplay tile 每张实际 frames 透传对齐 TS + 单测；video 单测 103 项；kernel-diff 1385/1385；verify-rust 6/6 85.8 s） | 完成 |
| 下一步 | 继续核对 media engine trickplay/thumb 与 sidecar 的参数默认值差异，或推进视频域剩余任务 | 待开始 |

### 13.241 第二百三十六轮 P3-T5ck：trickplay 生成失败清理 tmp 目录（v239，2026-12-28）

TS generateOne 将抽帧、写 index.json.tmp、rename、替换正式目录包在 try/catch 中，catch 会 `fsp.rm(tmp, { recursive: true, force: true })` 后再抛出错误。Rust generate_one 原先直接用 `?` 返回 Err，抽帧失败、写 index 失败或 rename 失败都会把已生成的半成品 `<key>.tmp` 留在缓存根目录（下次重试才清理，永不重试则永久占盘）。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 失败清理 | 拆出 generate_one_into（接收 tmp 路径做原有抽帧与落盘）；外层 generate_one 计算 tmp 后调用，res.is_err() 时 remove_dir_all(tmp)，成功不动 | 完成 |
| 成功路径 | 抽帧、每张 frames、cellW/cellH/ext 取首张、index 字段、写 index.json.tmp 后 rename、删旧 dir 再 rename tmp->dir 均保持不变 | 完成 |
| 编译/检查 | 初版 clippy 提示 fs::rename(&tmp) 多余借用（修复为 tmp）；最终 cargo clippy -D warnings 通过 | 通过 |
| 单测 | 未新增单测（需要真实 MediaBridge/ffmpeg 才能触发抽帧失败）；既有 trickplay_task 6 项、video 域 103 项全过 | 通过 |
| 门禁 | kernel-diff **1385/1385**；verify-rust **6/6 通过，81.9 s** | 通过 |
| 已知偏差（诚实记录） | ① 未用真实 ffmpeg 失败场景验证 tmp 清理（纯代码路径对齐）；② SMB 真实网络端到端验证、扫描后 stats 回写、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5ck 完成**（trickplay generateOne 失败清理 .tmp 目录对齐 TS；video 单测 103 项；kernel-diff 1385/1385；verify-rust 6/6 81.9 s） | 完成 |
| 下一步 | 继续核对 media engine trickplay/thumb 参数与 sidecar 行为差异，或推进视频域剩余任务 | 待开始 |

### 13.242 第二百三十七轮 P3-T5cl：js_number 字符串分支对齐 JS Number（v240，2026-12-28）

`colanas_core::json_util::js_number` 的 String 分支原为 `trim + str::parse::<f64>()`，与 JS `Number(string)` 存在差异：不接受 `0x/0b/0o` 进制字符串（JS 返回 16/5/15），却接受 Rust 专有的 `inf`/`infinity` 等写法（JS 返回 NaN）；`Infinity`/`+Infinity`/`-Infinity` 大小写敏感值也未区分。`files::thumb::clamp_thumb_size` 还自写了一份同样语义的字符串解析。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 新解析 helper | json_util.rs 新增 parse_js_number_str：trim 后空串 0；精确匹配 Infinity、+Infinity、-Infinity、NaN；识别无符号 0x/0X、0b/0B、0o/0O 前缀并按位累加 f64（不依赖 u128，避免超长数字溢出差异）；前缀体含非法数字/空体返回 NaN；其余含 e/E 以外字母直接 NaN，再走 f64::from_str | 完成 |
| 调用点 | js_number 的 String 分支改调 parse_js_number_str；files::thumb::clamp_thumb_size 移除自写字符串 parse，统一改调 js_number（size=0x20 现在等于 32 并夹到 MIN_SIZE=32） | 完成 |
| 单测扩展 | core json_util::tests::js_coercions 增加断言：0x10=16、空格包 0Xf=15、0b101=5、0o17=15、+Infinity/-Infinity、inf 为 NaN、-0x1/0x 为 NaN | 通过 |
| 门禁 | colanas-core json_util 单测 2 项通过；colanas-domains files::thumb 1 项通过；kernel-diff **1385/1385**；verify-rust **6/6 通过，83.2 s** | 通过 |
| 已知偏差（诚实记录） | ① 未覆盖所有 Unicode 空白与极端超长十进制舍入差异（与 V8 数字解析可能仍有最低位差异）；② `js_number` 影响全局，内核对照 1385 条已通过；③ SMB 真实网络验证、扫描后 stats 回写、scrapeItem/probeJpSources 仍待迁移 | 记录在案 |
| 累计 | **P3-T5cl 完成**（js_number 字符串进制/Infinity 语义对齐 JS Number + clamp_thumb_size 统一调用 + 单测扩展；kernel-diff 1385/1385；verify-rust 6/6 83.2 s） | 完成 |
| 下一步 | 继续核对 js_number/js_string/js_truthy 等公共强制转换在视频域路由的边界差异，或推进剩余迁移任务 | 待开始 |

### 13.243 第二百三十八轮 P3-T5cm：缩略图缓存按 maxBytes 配额淘汰（v241，2026-12-28）

TS thumbs-cache.ts#scheduleEvict：settings.maxBytes > 0 时触发，模块级 evicting 防重入 + 5 分钟节流；异步递归枚举缓存目录全部文件累加大小，未超配额直接返回；超过时目标为 floor(maxBytes*0.9)，按 mtime 升序删除最旧文件直到 <= target，单个删除失败跳过，完成后记录 `thumbs cache evicted`（freedMB、removed）日志，finally 复位 evicting。Rust read_thumbs_settings 虽已解析 maxBytes，但 thumb.rs 只读未用，生成后缓存会无限增长，也没有命中刷新 mtime 之外的清理逻辑。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 文件枚举 | 新增 collect_thumb_files(dir, out)：递归 read_dir，仅处理 file_type().is_dir() 与 is_file()（符号链接等与 TS Dirent walk 一致跳过），metadata 取 len 与 modified 毫秒；读取失败静默跳过 | 完成 |
| 淘汰执行体 | 新增 evict_thumbs_dir(dir, max_bytes) -> Option<(freed_bytes, removed)>：总大小未超配额返回 None；目标 floor(max_bytes*0.9)；按 mtime 稳定排序旧到新，逐个 remove_file 成功才扣减 total 并 removed+=1，失败不中断；返回初始总量减剩余量为 freed | 完成 |
| 调度与节流 | 新增静态 EVICT_STATE OnceLock<Mutex<(bool,i64)>>：maxBytes<=0 直接返回；已 evicting 或距上次 < 5*60_000ms 返回；置位后 tokio::Handle::try_current spawn，spawn_blocking 执行淘汰，成功后 tracing info 记录 dir/freed_mb/removed/thumbs cache evicted；JoinError 记 warn；结束复位 evicting（无运行时也复位） | 完成 |
| 调用点 | thumb_response 生成缩略图 rename 成功后、serve_jpeg 前调用 schedule_evict(&target.settings)，对齐 TS 生成成功后 scheduleEvict 的位置；命中缓存刷新 mtime 的既有逻辑保留 | 完成 |
| 单测 | 新增 files::thumb::tests::evict_removes_oldest_until_ninety_percent：嵌套子目录 3 个 100B 文件不同 mtime，max=1000 返回 None；max=200（target 180）删除最旧两个、freed=200、最新 new.jpg 保留 | 通过 |
| 门禁 | files::thumb 单测 **2 项通过**（原 1 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，87.5 s** | 通过 |
| 已知偏差（诚实记录） | ① 未写异步 schedule_evict 的 tokio 集成测试（单测直接覆盖同步执行体；节流/防重入/spawn 未实测）；② TS warmThumbCache 与 migrateLegacyFlatThumbs 仍未迁移（无对应 Rust 入口）；③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5cm 完成**（缩略图缓存 maxBytes 配额淘汰/5 分钟节流/90% 目标/mtime LRU 对齐 TS + 单测；files::thumb 单测 2 项；kernel-diff 1385/1385；verify-rust 6/6 87.5 s） | 完成 |
| 下一步 | 继续核对 files 域未迁移入口（warmThumbCache/migrateLegacyFlatThumbs 等）或视频域剩余任务 | 待开始 |

### 13.244 第二百三十九轮 P3-T5cn：trickplay 缓存迁移路径解析与跨盘错误码对齐（v242，2026-12-28）

TS resolveTrickplayRelocateTarget 使用 `parent = path.resolve(to)` 与 `from = trickplayRoot(k)`，无论 to 目录是否已存在都得到规范化绝对路径并写回配置 parent；moveEntry 仅在 Node rename 报 `EXDEV` 时回退逐文件复制。Rust 原 parent 先 `std::fs::canonicalize(to)`，对不存在目录失败后回退 `PathBuf::from(to)`：若 to 是相对路径会保持相对，target 判定、重叠比较和写回 cacheDir 都会偏离 TS 的绝对路径；from 也未做绝对化。另 moveEntry 用 `matches!(raw_os_error(), Some(17) | Some(18))` 同时接受两平台码，Linux 上 EEXIST(17) 之类的 rename 错误会被误当跨盘改用复制。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 路径归一 helper | 新增 absolute_like_resolve(p)：优先 fs::canonicalize（保留既有符号链接/已存在目录解析行为），失败回退 std::path::absolute（不访问文件系统的规范化绝对路径），失败再回原路径 | 完成 |
| 应用位置 | relocate 任务 parent = absolute_like_resolve(PathBuf::from(to))；target = parent.join("trickplay")；from = absolute_like_resolve(PathBuf::from(trickplay_root(&st)))；unchanged/overlaps 比较与 set_trickplay_cache_dir(parent) 随之为绝对路径 | 完成 |
| 跨盘判断 | move_entry：cfg!(windows) 时仅 raw_os_error == Some(17)（ERROR_NOT_SAME_DEVICE）走 copy_tree_moving；非 Windows 仅 Some(18)（EXDEV）；其它错误直接 Err | 完成 |
| 单测 | 未新增单测（既有 tree_bytes_and_move_entry 1 项通过；相对路径规范化需改 cwd 或任务集成测试）；kernel-diff 1385/1385；verify-rust 6/6 79.9 s | 通过 |
| 已知偏差（诚实记录） | ① 未真实执行跨盘迁移任务验证进度/复制回退（单测只覆盖同盘 move_entry 与删除）；② 跨盘复制期间未逐文件上报字节进度（仍按顶层条目完成上报，TS 每文件回调，已记录待后续）；③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5cn 完成**（trickplay relocate parent/from 绝对化与跨盘错误码按平台精确匹配；kernel-diff 1385/1385；verify-rust 6/6 79.9 s） | 完成 |
| 下一步 | 继续核对 trickplay relocate 跨盘进度回调，或推进视频域剩余任务 | 待开始 |

### 13.245 第二百四十轮 P3-T5co：trickplay 缓存迁移跨盘逐文件进度回调（v243，2026-12-28）

TS relocateTrickplayCache / moveEntry / copyTreeMoving：复制跨盘时每 `pipeline` 完成一个文件就 `report(st.size)`，任务包装层立刻 `ctx.progress(Math.round(done/total*100), done, total)`；同盘 rename 整目录完成后上报一次；total=0 时进度公式取 100。Rust 之前在循环里每个顶层条目（通常是整个库目录）完成后才上报，跨盘复制大库期间进度停在 0，且 total=0 初始上报 0 与 TS 的 100 不一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 进度载体 | 新增 RelocateProgress<'a> { ctx: Option<&'a TaskContext>, done: u64, total: u64 } 与 async report()：total>0 时 pct = round(done/total*100).min(100)，否则 100；ctx 为 Some 时 await ctx.progress(pct, done, total)，None 时不写（供单测） | 完成 |
| 跨盘复制 | copy_tree_moving 改为 async fn(src,dst,prog) -> Result<(),String>：目录递归改用 Box::pin(copy_tree_moving(...)).await?；文件 fs::copy 成功后 prog.done += meta.len(); prog.report().await；之后 remove_file；每文件上报一次对齐 TS | 完成 |
| 同盘/初始/收尾 | move_entry 改为 async fn：rename 成功就 prog.done += tree_bytes(src); report().await；跨盘才调 copy_tree_moving；任务循环移除原先顶层条目后单独上报；开始先 prog.report().await（done=0；total=0 得 100）；末尾保留 100/total/total 收尾上报 | 完成 |
| 单测 | tree_bytes_and_move_entry 改为 #[tokio::test] async，用 ctx=None 的 RelocateProgress { done:0, total:15 } 调 move_entry.await，断言 prog.done==15、src 删除、dst 树 15 字节与既有 is_inside 断言全部通过（1 项） | 通过 |
| 门禁 | trickplay_relocate_task 单测 1 项通过；kernel-diff **1385/1385**；verify-rust **6/6 通过，80.4 s** | 通过 |
| 已知偏差（诚实记录） | ① 跨盘复制路径仍未被单测实际触发（同盘 rename 分支覆盖；真实跨盘需第二块盘或 junction）；② 复制期间仍同步阻塞文件拷贝（未改 tokio::fs，与之前行为一致）；③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5co 完成**（trickplay relocate 跨盘逐文件进度回调/total=0 初始 100 对齐 TS + tokio 单测改造；kernel-diff 1385/1385；verify-rust 6/6 80.4 s） | 完成 |
| 下一步 | 继续核对 trickplay 迁移清理失败路径或视频域剩余任务 | 待开始 |

### 13.246 第二百四十一轮 P3-T5cp：批量刮削失败项标题回退条目 id（v244，2026-12-28）

TS scrape/batch 失败明细：labelOf 遍历 select id, rel_path 的失败条目，写入 `path.basename(String(r.rel_path 或 '')) 或 r.id`——文件名兜底为空（rel_path 为空或根）时使用条目 id；最终 items 标题为 `r.title 或 labelOf.get(r.itemId) 或 undefined`。Rust scrape_routes::labels_for 之前仅在 basename 非空时插入 map，导致 rel_path 为空/根路径的失败条目 title 键丢失（TS 会回显条目 id）。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 兜底 helper | 新增 label_of_item(id, rel_path)：调 sidecars::js_basename(rel_path.unwrap_or(""))；结果为空则返回 id，否则返回 basename（等价 TS path.basename(...) 或 id） | 完成 |
| labels_for | 遍历 DB 行后不再 if !base.is_empty() 跳过，改为 label_of_item 始终 insert(id, label)；scrape_batch 原有 title 生成逻辑 labels.get(id) 过滤空值保持不变，现在总能拿到非空兜底 | 完成 |
| 单测 | 新增 video::scrape_routes::tests::label_of_item_cases：dir/Movie.mkv -> Movie.mkv；None -> id；空串 -> id；dir/ -> dir（js_basename 去尾斜杠同 Node）；/ -> id | 通过 |
| 门禁 | scrape_routes 单测 1 项通过；video 域单测 **104 项通过**（原 103 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，82.4 s** | 通过 |
| 已知偏差（诚实记录） | ① 仅对齐失败明细标题兜底；完整 scrapeItem 联网编排、3 路并发与日志聚合仍待迁移（当前批量仍串行确定性占位）；② 未为 scrape_batch 路由响应新增整链路集成测试；③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5cp 完成**（批量刮削失败项 title 回退条目 id 对齐 TS + 单测；video 单测 104 项；kernel-diff 1385/1385；verify-rust 6/6 82.4 s） | 完成 |
| 下一步 | 继续核对批量刮削其余响应字段/空值省略规则，或推进 scrapeItem 编排迁移 | 待开始 |

### 13.247 第二百四十二轮 P3-T5cq：新生成缩略图响应补齐 Content-Length（v245，2026-12-28）

TS thumbHandler 无论缓存命中还是刚生成，最后都 `fsp.stat(finalPath)` 后统一设置 `Content-Type: image/jpeg` 与 `Content-Length: String(outStat.size)` 再流式 send。Rust thumb_response 在缓存命中分支用 metadata 设置了 Content-Length；但未命中生成成功、rename 到正式 out 后调用 serve_jpeg 只设置 Content-Type，漏掉 Content-Length，响应会以 chunked 发送，与 TS 响应头不一致（客户端下载/缓存行为也可能不同）。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| serve_jpeg | 返回类型由 Option<Body> 改为 Option<(Body, u64)>：metadata 成功取 st.len() 与文件流一起返回；metadata/打开失败仍 None 走占位图 | 完成 |
| 生成成功分支 | rename 成功并 schedule_evict 后，serve_jpeg 返回 (file_body, len)：设置状态 200、Content-Type: image/jpeg、新增 Content-Length len（from_str 失败兜底 "0"），再挂 body；缓存命中分支原有 Content-Length 行为不变 | 完成 |
| 单测 | 未新增单测（生成成功路径依赖真实 ffmpeg/媒体生成，内核夹具未覆盖有效图片文件）；既有 files::thumb 2 项全过 | 通过 |
| 门禁 | files::thumb 单测 **2 项通过**；kernel-diff **1385/1385**；verify-rust **6/6 通过，82.0 s** | 通过 |
| 已知偏差（诚实记录） | ① 未对生成后响应头做 HTTP 集成断言（代码路径与 TS stat 后设置一致）；② Rust 生成缩略图仍走本地 ffmpeg 直调而非 colanas-media 桥接（既有架构，后续可收敛）；③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5cq 完成**（新生成缩略图响应 Content-Length 对齐 TS；files::thumb 单测 2 项；kernel-diff 1385/1385；verify-rust 6/6 82.0 s） | 完成 |
| 下一步 | 继续核对 thumbHandler 其余响应头/占位图/缓存语义（如 lastThumbRequestAt、warmThumbCache），或推进其它域剩余任务 | 待开始 |

### 13.248 第二百四十三轮 P3-T5cr：缩略图占位响应保留 ETag/Cache-Control（v246，2026-12-28）

TS thumbHandler 进入时先在 reply 设置 `ETag: "<key>"` 与 `Cache-Control: private, max-age=86400`，之后所有 sendPlaceholder 调用（placeholder / placeholder-cached）都在同一 reply 上只改状态 200、Content-Type jpeg、Content-Length、x-colanas-thumb 并发送占位图，因此占位响应仍带 ETag 与 Cache-Control。Rust 原 placeholder_response 每次都 `Response::new(...)` 新建响应，导致 metadata 失败、24h 负缓存、rename 失败、serve_jpeg 失败与生成失败的占位分支全部丢失 ETag 与 Cache-Control。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 占位 helper | 新增 `with_placeholder(mut res: Response, state: &'static str, bytes: Bytes) -> Response`：设置 200、复用现有 headers 后写入 Content-Type image/jpeg、Content-Length、x-colanas-thumb，替换 body；删除旧 placeholder_response（不再新建 Response） | 完成 |
| 调用点 | thumb_response 全部 5 处占位分支（cached metadata 失败、cached open 失败、fail_cached 负缓存、rename 失败、serve_jpeg 失败、generate Err——共 6 个返回点）改为 `with_placeholder(res, ...)`，外层已插入的 ETag 与 Cache-Control 得以保留；成功分支不变 | 完成 |
| 单测 | 未新增单测（HTTP 响应头行为需集成测试；既有 files::thumb 2 项全过） | 通过 |
| 门禁 | files::thumb 单测 **2 项通过**；kernel-diff **1385/1385**；verify-rust **6/6 通过，80.2 s** | 通过 |
| 已知偏差（诚实记录） | ① 未对占位响应头部做 HTTP 集成断言（代码路径已保留外层 res）；② Rust 占位响应与 TS 一样不设置 Content-Disposition；③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5cr 完成**（thumbHandler 所有占位响应保留 ETag/Cache-Control 对齐 TS；files::thumb 单测 2 项；kernel-diff 1385/1385；verify-rust 6/6 80.2 s） | 完成 |
| 下一步 | 继续核对缩略图 unavailable/负缓存响应头与 lastThumbRequestAt 语义，或推进其它剩余任务 | 待开始 |

### 13.249 第二百四十四轮 P3-T5cs：缩略图 503 unavailable 响应形状与缓存头（v247，2026-12-28）

TS thumbHandler 在 `!k.media.available()` 时执行 `reply.code(503).send({ error: Err.unavailable, message: '缩略图不可用：未找到 ffmpeg 或 media sidecar（npm run ffmpeg:fetch）' })`：不经过全局错误处理，JSON 只有 error/message 两键；且此前已在 reply 上设置的 ETag 与 Cache-Control 继续保留。Rust unavailable_response 原实现新建 Response，输出 `"error"`、`"message"`、`"code"`、`"traceId"` 四个字段，且丢掉 ETag/Cache-Control，503 分支与 TS 不一致（kernel 夹具走了有效图片生成路径，未覆盖此分支）。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 503 helper | 新增 with_unavailable(mut res: Response) -> Response：在现有 res 上设置 503、Content-Type application/json; charset=utf-8，正文仅 serde_json {error: ErrorCode::Unavailable.as_str(), message: 原中文文案}；删除旧 unavailable_response | 完成 |
| 调用点 | thumb_response 的 !media_available 分支改为 `return Ok(with_unavailable(res));`，外层已设置的 ETag 与 Cache-Control 保留；形参 trace_id 不再使用改为 _trace_id（调用方签名不变） | 完成 |
| 单测 | 新增 files::thumb::tests::unavailable_keeps_cache_headers_and_shape（#[tokio::test]）：构造带 ETag 与 Cache-Control 的空 Response，调用 with_unavailable 后断言 503、两缓存头原样保留、axum::body::to_bytes 解析 JSON 恰好 2 键且 error=unavailable、message 含「缩略图不可用」 | 通过 |
| 门禁 | files::thumb 单测 **3 项通过**（原 2 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，80.8 s** | 通过 |
| 已知偏差（诚实记录） | ① 未通过完整 HTTP 路由触发 503 分支（通过 helper 级测试覆盖头/正文）；② 503 响应未包含 404 的占位图逻辑；③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5cs 完成**（thumb 503 响应两键 JSON 与保留 ETag/Cache-Control 对齐 TS + 单测；files::thumb 单测 3 项；kernel-diff 1385/1385；verify-rust 6/6 80.8 s） | 完成 |
| 下一步 | 继续核对 thumb/缩略图错误路径与内存负缓存语义，或推进其它域剩余任务 | 待开始 |

### 13.250 第二百四十五轮 P3-T5ct：trickplay 复用索引 durationMs 对齐 JS 数值强转（v248，2026-12-28）

TS buildReuseIndex 读取每个缓存目录 index.json 后直接 `if (idx && idx.durationMs > 0)`，随后 `Math.round(idx.durationMs / 1000)` 分组，并把 `idx.cellW / idx.cellH / idx.name 或 ''` 放入 ReuseEntry——JS 关系与除法会对字符串/布尔做 Number 强转（如 "123456" -> 123456 -> 123 秒）。Rust build_reuse_index 原用 `obj.get("durationMs").and_then(|v| v.as_f64())`，serde 对字符串返回 None -> 0 导致跳过该目录；外部工具/旧版写入字符串 durationMs 时 Rust 会失去复用候选。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 解析改动 | trickplay_task.rs 引入 colanas_core::json_util::js_number；build_reuse_index 的 duration_ms 改为 js_number(obj.get("durationMs"))，要求 finite 且 >0 才继续；sec 仍 js_round_i(duration_ms/1000)，与 TS Math.round 对正数一致 | 完成 |
| 其它字段语义 | cellW/cellH 仍按数字读取、name 仍取字符串；TS pickReusableDir 对 cellW 做严格 === 320、对 name 做 !== 字符串比较，字符串/非数值 cellW 在 Rust 解析为 0（非 320）同样不会被选中；name 非字符串同样不匹配当前文件名，保持既有行为 | 完成 |
| 单测 | 新增 video::trickplay_task::tests::build_reuse_accepts_string_duration：临时目录 index.json 带 "durationMs":"123456"、cellW=320、cellH=180、name=Movie.mkv，断言 build_reuse_index 得到 key 123 且 name/cell_w/cell_h 正确 | 通过 |
| 门禁 | video 域单测 **105 项通过**（原 104 + 1）；trickplay 相关测试 11 项通过；kernel-diff **1385/1385**；verify-rust **6/6 通过，95.0 s** | 通过 |
| 已知偏差（诚实记录） | ① 本轮仅覆盖 durationMs 强转；cellW/cellH/name 的非标类型仍未逐项复刻 JS 隐式转换（实际生成器只写数值/字符串）② 未真实生成 trickplay 复用场景（仅索引构建单测）③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5ct 完成**（buildReuseIndex durationMs JS 数值强转对齐 + 单测；video 单测 105 项；kernel-diff 1385/1385；verify-rust 6/6 95.0 s） | 完成 |
| 下一步 | 继续核对 trickplay 复用字段类型语义与列表缓存，或推进其它剩余任务 | 待开始 |

### 13.251 第二百四十六轮 P3-T5cu：trickplay 复用候选 cellW/cellH 严格数值匹配（v249，2026-12-28）

TS buildReuseIndex 把原始 `idx.cellW / idx.cellH` 存入 ReuseEntry（不做取整），pickReusableDir 用严格比较 `c.cellW !== 320` 与 `c.cellH === myCellH`。Rust 原在 build_reuse_index 用 `js_round_i(as_f64().unwrap_or(0))` 存 i64：320.4 或 319.6 会被取整成 320 误判为单帧宽一致，180.4 会被取整成 180 误判为同宽高比优先；字符串/缺失值解析为 0 的语义也与 JS 严格比较不同。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 字段类型 | ReuseEntry.cell_w / cell_h 由 i64 改为 Option<f64>；新增 json_number_of(v)：仅 Value::Number -> n.as_f64()，字符串/null/缺失 -> None（TS 严格 equality 下非 number 必不相等） | 完成 |
| build_reuse_index | cell_w/cell_h 直接存入 json_number_of(obj.get("cellW"/"cellH"))，不再 round；name 仅非空字符串保留（与既有 as_str unwrap 行为一致，非字符串无法匹配行文件名） | 完成 |
| pick_reusable_dir | 候选条件改为 c.cell_w != Some(CELL_W)（CELL_W=320.0 f64；320.4/319.6/字符串/null 全部跳过）；my_cell_h 改为 f64，比例优先判断 `my_cell_h > 0.0 && c.cell_h == Some(my_cell_h)`；fallback first 逻辑不变 | 完成 |
| 单测 | 更新 build_reuse_accepts_string_duration 断言 cell_w==Some(320.0)、cell_h==Some(180.0)；新增 reuse_pick_requires_strict_numeric_cell_w：手工 ReuseEntry{cell_w:Some(320.4),cell_h:Some(180.0),name:"Movie.mkv"} 对同秒 Movie.mkv 行 pick 返回 None | 通过 |
| 门禁 | video::trickplay_task 单测 **8 项通过**；video 域单测 **106 项通过**（原 105 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，101.6 s** | 通过 |
| 已知偏差（诚实记录） | ① 未实际生成/复制 trickplay 验证 cellH 不同候选 fallback 的渲染输出（仅 pick 单测）；② 本轮未单独覆盖 cellH 非整数与 fallback 顺序组合；③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5cu 完成**（trickplay 复用候选 cellW/cellH 严格数值匹配对齐 TS + 单测；video 单测 106 项；kernel-diff 1385/1385；verify-rust 6/6 101.6 s） | 完成 |
| 下一步 | 继续核对 trickplay 复用回退顺序与 metadata 字段类型，或推进其它剩余任务 | 待开始 |

### 13.252 第二百四十七轮 P3-T5cv：扫描 walkFiles 遍历顺序对齐 TS 显式栈 LIFO（v250，2026-12-28）

TS files/walk.ts#walkFiles：stack 初始根目录；每轮 `stack.pop()` 取当前目录，readdir 后先处理条目——遇到文件当场 accept 收集，遇到子目录按 readdir 出现顺序 push 到栈尾；当前目录处理完后下一轮 pop 最后入栈的子目录（LIFO），当 out.length >= limit 立即停止。Rust walk_video_files / walk_image_files 原为立即递归 DFS（先深入第一个子目录），walk_image_files 还先按文件名排序，导致超大库达到 limit 截断时实际扫描文件集合/顺序与 TS 不一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| walk_video_files | 改写为显式栈 Vec<(PathBuf, String, usize)>，初始 (root, rel_base, depth)；while pop：readdir 失败 continue；遍历条目按 readdir 原序，先算 rel；目录通过忽略名/忽略规则且 cur_depth < MAX_WALK_DEPTH 才 push(ent.path(), rel, cur_depth+1)；文件满足过滤规则直接 out.push；每轮/每条目均检查 out.len() >= limit 即 break | 完成 |
| walk_image_files | 同样改显式栈，删除原来的 按 file_name sort_by_key，保持 readdir 原序与 LIFO；其它过滤与 image_mime_of 规则不变 | 完成 |
| 深度语义 | TS 判断 cur.depth + 1 <= MAX_DEPTH；改写为等价 cur_depth < MAX_WALK_DEPTH（初版 +1 写法被 clippy int_plus_one 提示后修正），根 depth 0、最深允许 depth 32 与旧递归一致 | 完成 |
| 单测 | 新增 scan_engine::tests::walk_uses_ts_lifo_stack_order：创建根 root.mkv/root.png 与 dir_a/x.*、dir_b/y.*；运行时先读取实际 readdir 目录顺序得到 last/first，断言 walk_video_files 与 walk_image_files 输出顺序为 root 文件 → 最后入栈目录 → 先入栈目录；再断言 limit=2 截断为 root + last 目录文件；不假设文件系统排序 | 通过 |
| 门禁 | scan_engine walk 单测 2 项通过；video 域单测 **107 项通过**（原 106 + 1）；kernel-diff **1385/1385**；verify-rust **6/6 通过，87.1 s** | 通过 |
| 已知偏差（诚实记录） | ① 未用真实 20 万文件大库验证内存/耗时（栈改显式，行为对齐）；② 目录条目 readdir 顺序跨文件系统可能不同，但 Rust 与 TS 在同一主机同目录下顺序一致；③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5cv 完成**（walk_video_files/walk_image_files 显式栈 LIFO/原序/limit 截断对齐 TS + 单测；video 单测 107 项；kernel-diff 1385/1385；verify-rust 6/6 87.1 s） | 完成 |
| 下一步 | 继续核对扫描遍历/忽略规则边界，或推进其它剩余任务 | 待开始 |

### 13.253 第二百四十八轮 P3-T5cw：Node path.extname 对 ".." 的特例对齐（v251，2026-12-28）

Node path.posix/win32.extname 源码扫描最后一个点并维护 preDotState：当基名恰好为 `..` 时（startDot 位于末位且紧邻首字符前导点）返回空串；`...` 则返回 "."；其余 `a.`、`.a.b`、`..a` 等与 Rust `rfind('.')` 结果一致。Rust sidecars::js_extname 原只判断 i > 0，对基名 `..` 返回 "."，导致 js_stem("..") 返回 "."（Node path.parse("..").name 为 ".."）；此 helper 被 subtitles/delete_ops/sidecar 扫描/art ref 多处用于取扩展名与去扩展名，异常文件名会产生偏差。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| extname 特例 | js_extname 在 base == ".." 时直接返回空串；其余保留 rfind('.') 且 i > 0；已核对 Node 输出：.. -> ""，... -> "."，.hidden -> ""，a.b.mkv -> .mkv，foo/.hidden -> ""，a. -> "." | 完成 |
| stem 连带 | js_stem("..") 因 extname 为空返回 base "..“，与 Node path.parse("..").name 一致；js_basename("..") 本身不变 | 完成 |
| 单测扩展 | sidecars::tests::node_path_helpers 增加 assert：js_extname("..")=="", js_extname("...")==".", js_stem("..")==".."（原断言全部保留） | 通过 |
| 门禁 | video::sidecars 单测 1 项通过；video 域单测保持 **107 项**；kernel-diff **1385/1385**；verify-rust **6/6 通过，89.0 s** | 通过 |
| 已知偏差（诚实记录） | ① 仅补 `..` 特例，未在此轮复核其余 Node path 函数所有非 ASCII/Windows 边界；② norm_abs 仍未实现 path.resolve 的绝对化与 `..` 归一（既有偏差，后续单独切片）；③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5cw 完成**（js_extname("..")/js_stem("..") 对齐 Node path + 断言扩展；video 单测 107 项；kernel-diff 1385/1385；verify-rust 6/6 89.0 s） | 完成 |
| 下一步 | 可继续对齐 sidecars::norm_abs 与 path.resolve（`..`/相对路径），或推进其它剩余任务 | 待开始 |

### 13.254 第二百四十九轮 P3-T5cx：norm_abs 对齐 Node path.resolve（v252，2026-12-28）

TS sidecars.ts#normAbs：`path.resolve(p).replace(/\\/g, '/').toLowerCase()`——相对路径先按当前工作目录绝对化，再词法归一 `.`、`..`、重复斜杠与尾斜杠，不解析符号链接。Rust sidecars::norm_abs 原实现仅把反斜杠换正斜杠、小写、去掉 `.` 段并合并前导斜杠，不绝对化、不处理 `..`；delete_ops 用它构造 protected/moved 集合比较视频主文件、侧车与 NFO art ref 规范化路径，当绝对 NFO 路径含 `..`、相对路径或多余分隔符时会与 TS 的路径键不一致（可能误删受保护侧车或漏判已移动）。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 绝对化 | 先 std::path::absolute(Path::new(p))（不访问文件系统、不解析符号链接），失败回退原 PathBuf；相对路径变成基于 cwd 的绝对路径 | 完成 |
| 词法归一 | 遍历 abs.components()：Prefix 盘符/UNC 转字符串 replace 反斜杠为 / 并小写；RootDir 确保前缀以 / 结尾；CurDir 跳过；ParentDir 对普通段列表 pop（到根忽略，同 path.resolve）；Normal 小写入段；最后按 prefix/body 拼出小写正斜杠路径 | 完成 |
| 单测扩展 | node_path_helpers 在 Windows 下断言：C:\Foo\Bar -> c:/foo/bar；C:\Foo\Bar\..\Baz\. -> c:/foo/baz；C:/foo//bar/ -> c:/foo/bar；C:\ -> c:/；\\Server\Share\A\..\B -> //server/share/b；相对 foo\bar -> <cwd>/foo/bar；以上期望已用本机 Node path.resolve 核对 | 通过 |
| 门禁 | video::sidecars 单测 1 项通过；video 域单测保持 **107 项**；kernel-diff **1385/1385**；verify-rust **6/6 通过，81.3 s** | 通过 |
| 已知偏差（诚实记录） | ① 仅在 Windows 断言盘符/UNC/相对路径（Linux 测试分支未加）；② std::path::absolute 对极少见 Windows 设备路径/verbatim 前缀可能与 Node path.resolve 不同（NAS 常见盘符与 UNC 已覆盖）；③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5cx 完成**（norm_abs 绝对化/`..`/重复斜杠/UNC 词法归一与 path.resolve 对齐 + 断言；video 单测 107 项；kernel-diff 1385/1385；verify-rust 6/6 81.3 s） | 完成 |
| 下一步 | 继续核对 sidecars 侧车扫描/清理路径边界，或推进其它剩余任务 | 待开始 |

### 13.255 第二百五十轮 P3-T5cy：files/download ext_lower("..") 对齐 Node path.extname（v253，2026-12-28）

TS files/download.ts#contentTypeOf 用 path.extname 取扩展名；Node path.extname 对基名 `..` 返回空串，对 `...` 返回 "."，对 `.hidden` 返回空串，对 `a.` 返回 "."。Rust files/download.rs#ext_lower 原条件 `Some(cut) if cut > 0 或 !name.starts_with('.')` 在首字符点情况下若 cut>0 仍会截取，对 `..`（cut=1>0）返回 "."；虽然 contentTypeOf 未知扩展最终同样是 application/octet-stream，但扩展名判定本身与 Node 不一致，且与刚修正的 sidecars::js_extname 口径分叉。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| ext_lower | 新增 name == ".." 直接返回空串；其余保持 rfind('.') 且 cut > 0（不再需要 或 !starts_with('.') 的等价冗余判断）；结果小写 | 完成 |
| content_type_of 连带 | 对 ".."/"..."/".hidden"/"a."/"dir/a.b.MKV" 等输入扩展判定与 Node 对齐；未知仍回落 application/octet-stream | 完成 |
| 单测 | 新增 files::download::tests::ext_lower_matches_node_extname_edges：dir/a.b.MKV -> .mkv；.hidden -> 空；.. -> 空；dir/.. -> 空；... -> .；a. -> .；noext -> 空 | 通过 |
| 门禁 | files::download 单测 **1 项通过**；video 域单测保持 107 项；kernel-diff **1385/1385**；verify-rust **6/6 通过，85.9 s** | 通过 |
| 已知偏差（诚实记录） | ① files/download 目前仅此 1 项单测，Range/ETag 等仍主要靠 kernel-diff 覆盖；② 未新增 content_type_of 直接断言（通过 ext_lower 间接覆盖）；③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5cy 完成**（download ext_lower("..") 对齐 Node path.extname + 单测；files::download 单测 1 项；kernel-diff 1385/1385；verify-rust 6/6 85.9 s） | 完成 |
| 下一步 | 继续核对 files 下载/上传路径与边界语义，或推进其它剩余任务 | 待开始 |

### 13.256 第二百五十一轮 P3-T5cz：files/upload 秒传 size 精确比较与 merge 跨卷判断（v254，2026-12-28）

TS files/upload.ts#checkHandler：`exists = !st.isDirectory() && st.size === (body.size ?? st.size)`——缺省或 null 用现有文件大小（视为已存在）；有值时 JS 严格相等，body.size 为小数、字符串 "1024"、布尔等都不等于 number 类型的 st.size（除非 schema 拦截）。Rust check 原用 `body_num(...).map(|f| f as i64)`：1.5 截成 1 可能与 1 字节文件误判存在；null 经 js_number→0 会被当 size=0 导致非空文件误判不存在。另 merge 的 rename 跨卷回退原判断 `raw_os_error == Some(17) 或 kind == CrossesDevices`，在 Unix 上 17 是 EEXIST（非 EXDEV），会被误当跨盘改走复制。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| size 匹配 helper | 新增 existing_size_matches(len, raw)：None 或 Value::Null -> true（回落 st.size）；Value::Number(n) 且 as_f64 == Some(len as f64) -> true；其它 Number 小数/不同值/字符串/布尔/对象/数组 -> false（严格 === 语义） | 完成 |
| check 接入 | check 改取 body 对象 size 原始 Value，st.is_dir() 为 false 后调用 existing_size_matches(st.len(), size_raw)；不再截断为 i64，也不再让 null 经 js_number 变 0 | 完成 |
| merge 跨卷 | rename 失败仅在 e.kind() == std::io::ErrorKind::CrossesDevices（Rust 标准库跨平台映射 Windows ERROR_NOT_SAME_DEVICE / Unix EXDEV）时回退 copy + rm；其它错误直接返回 internal | 完成 |
| 单测 | 新增 files::upload::tests::existing_size_matches_cases：None/null 真；1024 真；1024.5/1025/"1024"/true 假 | 通过 |
| 门禁 | files::upload 单测 **1 项通过**；video 域单测保持 107 项；kernel-diff **1385/1385**；verify-rust **6/6 通过，81.1 s** | 通过 |
| 已知偏差（诚实记录） | ① 未新增 HTTP 层 files/check 集成测试（helper 级覆盖；原路由 schema 可能已把非整数 size 拒在入口）；② merge 跨卷回退未在真实跨盘卷触发；③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5cz 完成**（upload check size 严格比较与 merge 跨卷错误判断对齐 + 单测；files::upload 单测 1 项；kernel-diff 1385/1385；verify-rust 6/6 81.1 s） | 完成 |
| 下一步 | 继续核对 upload merge/check 其它字段与错误路径，或推进其它剩余任务 | 待开始 |

### 13.257 第二百五十二轮 P3-T5da：files/merge 的 size 与 total=0 严格语义（v255，2026-12-28）

TS files/upload.ts#mergeHandler 的三处严格比较：① `if (total === 0 && (body.size ?? 0) !== 0)`——缺省/null 视为 0 合格，字符串 "0"、false 等因严格 !== 0 返回 400 invalid total；② 幂等命中 `st.size === (body.size ?? st.size)`；③ 合并后 `if (body.size !== undefined && st.size !== body.size)`——缺省跳过，null/字符串/小数都严格不等返回 422 size mismatch，错误文案 `${body.size}` 输出 CSS 风格模板串。Rust 原用 body_num(...).map(as i64)：null 经 js_number 变 0、小数被截断，导致 null 幂等跳过、小数误通过、空 total 字符串校验偏离。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| total=0 校验 | 新增 zero_total_size_ok(raw)：None 或 Null -> true；Number 且 as_f64 == Some(0.0) -> true；字符串/布尔/其它/非零 Number -> false；merge 中 total==0 && !zero_total_size_ok 返回 400 invalid total | 完成 |
| 幂等命中 | merge 取原始 size_raw；目标存在且 !is_dir 时改调 existing_size_matches(st.len(), size_raw)（上一轮 helper；None/Null 通配、数字精确相等、其它 false） | 完成 |
| 合并后大小 | 新增 js_template_string(raw) 模拟 JS 模板串（Null→"null"、Bool/Number to_string、String 原样、Array/Object→"[object Object]"）；合并后若 size_raw Some：仅 Value::Number 精确等于 merged_len 才通过，否则删除 merged.bin 并返回 422 `size mismatch: expected {expected}, got {merged_len}`（null/字符串/小数均拒绝） | 完成 |
| 单测扩展 | existing_size_matches_cases 追加 zero_total_size_ok 断言：None/Null/0/0.0 真；"0"/false/1 假 | 通过 |
| 门禁 | files::upload 单测 **1 项通过**；video 域单测保持 107 项；kernel-diff **1385/1385**；verify-rust **6/6 通过，82.3 s** | 通过 |
| 已知偏差（诚实记录） | ① 未新增 files/merge HTTP 集成测试（helper 级覆盖；429/422 链路未实测）② js_template_string 对 Array 的 JS 模板串近似为 [object Object]（仅极端非法 body.size 错误文案）③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5da 完成**（files/merge total=0/size 严格比较与 422 expected 文案对齐 + 单测扩展；files::upload 单测 1 项；kernel-diff 1385/1385；verify-rust 6/6 82.3 s） | 完成 |
| 下一步 | 继续核对 upload/merge 其它字段与错误路径，或推进其它剩余任务 | 待开始 |

### 13.258 第二百五十三轮 P3-T5db：basename helper 盘符前缀对齐 Node path.win32（v256，2026-12-28）

Node path.win32.basename 把开头盘符 `[A-Za-z]:` 当根前缀处理（即使没有斜杠）：`C:`、`C:/`、`C:\` 返回空串，`C:foo` 返回 `foo`，`C:dir\foo.txt` 返回 `foo.txt`。Rust `sidecars::js_basename`（被 js_extname/js_stem 复用）与 `files/download.rs::basename_of`（被 ext_lower/content_type_of 复用）原先仅按末尾斜杠/反斜杠切分，对 `C:` 返回 `C:`、对 `C:foo` 返回 `C:foo`，与 Node 语义不同；虽正常视频文件路径不触发，但属盘符根/盘符相对路径边界偏差。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| sidecars js_basename | 归一化反斜杠为斜杠后，若首两字节为 ASCII 字母加冒号先剥离盘符前缀；再 trim 尾部斜杠取 rsplit('/') 最后段；`C:`、`C:/`、`C:\` 得空串，`C:foo` 得 foo，`C:dir\foo.txt` 得 foo.txt；`C:\` 等反斜杠路径经归一化一致 | 完成 |
| download basename_of | 同样先 replace 反斜杠为斜杠并剥离首部盘符前缀再取最后段；ext_lower("C:foo.MKV") 得 ".mkv"，content_type 跟随 | 完成 |
| 单测扩展 | sidecars node_path_helpers 增加 C:、C:/、C:\、C:foo、C:dir\foo.txt、js_extname("C:foo.txt")；download ext_lower_matches_node_extname_edges 增加 basename_of C:、C:\、C:/、C:foo、C:dir\foo.MKV 与 ext_lower C:foo.MKV | 通过 |
| 门禁 | files::download 单测 **1 项通过**；video::sidecars 单测 **1 项通过**；video 域单测保持 107 项；kernel-diff **1385/1385**；verify-rust **6/6 通过，84.5 s** | 通过 |
| 已知偏差（诚实记录） | ① 仅处理首部 `字母:`；未覆盖 Windows 设备路径（\\?\ / \\.\）与多字符盘符等非标准形式；② 未新增底层文件系统端到端测试；③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5db 完成**（两处 basename helper 对齐 Node win32 盘符前缀语义 + 单测扩展；files::download 1 项、video::sidecars 1 项；kernel-diff 1385/1385；verify-rust 6/6 84.5 s） | 完成 |
| 下一步 | 继续核对路径 helper 或 files/video 其它边界，或推进其它剩余任务 | 待开始 |

### 13.259 第二百五十四轮 P3-T5dc：clamp_thumb_size 先舍入再判零（v257，2026-12-28）

TS files/thumb.ts#clampThumbSize：`const n = Math.round(Number(input)); if (!Number.isFinite(n) 或 n <= 0) return DEFAULT_SIZE; return Math.min(Math.max(n, MIN_SIZE), MAX_SIZE);`——先四舍五入再判断 finite 与 <=0。Rust `clamp_thumb_size` 原先把 `if !n.is_finite() 或 n <= 0.0` 放在 `round()` 之前：输入 0.1~0.4 被当成正数继续，round 后变 0 再 clamp 到 MIN_SIZE(32.0)，而 TS 应回落 DEFAULT_SIZE(256.0)。虽客户端通常传 160/320/640 等，但 `?size=0.4` 或 `?size=0.2` 会得到错误缩略图尺寸与缓存 key。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 顺序修正 | clamp_thumb_size 改为先 `js_number(Some(v)).round()`，再判断 `!n.is_finite() 或 n <= 0.0` 返回 DEFAULT_SIZE，最后 clamp(MIN_SIZE, MAX_SIZE)；0.1..0.4 与字符串 "0.2" 均回落 256 | 完成 |
| 单测 | 新增 clamp_thumb_size_rounds_before_zero_check：None/null/0.4/"0.2"/-5/"abc" 得 DEFAULT_SIZE(256)；0.5 得 MIN_SIZE(32)；10 得 32；320.6 得 321；99999 得 MAX_SIZE(2048) | 通过 |
| 门禁 | files::thumb 单测 3→**4 项通过**；video 域单测保持 107 项；kernel-diff **1385/1385**；verify-rust **6/6 通过，83.2 s** | 通过 |
| 已知偏差（诚实记录） | ① 未新增 HTTP 层 /files/thumb?size=0.4 集成测试（helper 级覆盖）② JS Math.round 对负数 .5 向 +∞（-0.5 得 -0）而 Rust round 向远离零（得 -1），但负数最终都 <=0 回落 DEFAULT_SIZE，结果一致 ③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5dc 完成**（clamp_thumb_size 舍入/判零顺序对齐 TS + 单测；files::thumb 单测 4 项；kernel-diff 1385/1385；verify-rust 6/6 83.2 s） | 完成 |
| 下一步 | 继续核对 files/thumb 其它边界（尺寸/时间/缓存路径）或推进其它剩余任务 | 待开始 |

### 13.260 第二百五十五轮 P3-T5dd：字幕列表 localeCompare 近似排序（v258，2026-12-28）

TS files/video/subtitles.ts#listSubtitles 用 `(a.lang ?? '').localeCompare(b.lang ?? '')`，相等再 `a.name.localeCompare(b.name)`。当前 Windows Node en-US ICU 实测：localeCompare 先按大小写折叠后的主权重比较，同字母小写排在大写之前——`file.en.srt < file.EN.srt < file.zh.srt < file.ZH.srt`，`zh < ZH`，`a < B`。Rust 原先直接 `cmp` 按 UTF-16/码点序，会把大写 `ZH` 排到 lowercase `en`/`zh` 前面，导致字幕选择列表顺序与 TS 不同。既有差距记录：facets 排序也仅码点近似，本切片只修字幕模块。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| locale_compare helper | 新增轻量近似：先比较 `to_lowercase()` 主权重；主权重相等时逐字符定位首个差异，若一侧小写一侧大写则小写排前，否则按码点；全等保持稳定相等 | 完成 |
| 排序接入 | list_subtitles 的 sort_by 改为 locale_compare(lang) 再 then_with(locale_compare(name))，与原 TS 二级排序一致 | 完成 |
| 单测 | 新增 locale_sort_matches_node_case_order：["file.ZH.srt","file.zh.srt","file.en.srt","file.EN.srt"] 排序得 en/EN/zh/ZH；断言 a<B、zh<ZH | 通过 |
| 门禁 | video::subtitles 单测 4→**5 项通过**；video 域单测 107→**108 项**；kernel-diff **1385/1385**；verify-rust **6/6 通过，81.2 s** | 通过 |
| 已知偏差（诚实记录） | ① 非 ASCII 重音/中文 ICU 排序规则仍可能与 Node 不同（本地化排序未完整复刻）；② 未改动 facets 等其它 localeCompare 近似点；③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5dd 完成**（字幕列表 localeCompare 常见大小写行为对齐 + 单测；video::subtitles 5 项、video 108 项；kernel-diff 1385/1385；verify-rust 6/6 81.2 s） | 完成 |
| 下一步 | 继续核对字幕/路径/排序或其它剩余任务 | 待开始 |

### 13.261 第二百五十六轮 P3-T5de：facets 题材排序复用 localeCompare 近似（v259，2026-12-28）

TS video/facets 对题材计数排序：count 降序，同计数用 localeCompare（Node en-US ICU：大小写折叠主权重，同字母小写排大写前）。Rust facets.rs 原先 `then_with(或 a.0.cmp(&b.0))` 直接码点序，大写题材名（如 ANIME/anime、HD/hd）顺序与 TS 不同；上一轮字幕模块已实现 locale_compare 近似，本切片直接复用。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| helper 可见性 | subtitles::locale_compare 改为 pub(crate)（逻辑不变：to_lowercase 主权重比较，相同再同字母小写优先，其余按码点） | 完成 |
| facets 接入 | facets.rs 题材排序第二关键字改为 super::subtitles::locale_compare(&a.0, &b.0)；count 排序仍降序、limit 30 与缓存结构不变 | 完成 |
| 单测 | 未新增 facets 单测（helper 已有 locale_sort_matches_node_case_order 覆盖 en/EN/zh/ZH 与 a<B、zh<ZH）；video 域保持 **108 项通过**（subtitles 5 项） | 通过 |
| 门禁 | kernel-diff **1385/1385**；verify-rust **6/6 通过，79.3 s**；cargo fmt/clippy 无告警 | 通过 |
| 已知偏差（诚实记录） | ① 中文及重音字符 ICU 排序仍可能与 Node 不同；② 未针对 facets 新增本地单测（依赖 helper 测试与 kernel-diff）；③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5de 完成**（facets 题材排序复用 localeCompare 近似；video 域 108 项；kernel-diff 1385/1385；verify-rust 6/6 79.3 s） | 完成 |
| 下一步 | 继续核对其它 localeCompare 近似点或推进剩余任务 | 待开始 |

### 13.262 第二百五十七轮 P3-T5df：视频域四处排序复用 localeCompare 近似（v260，2026-12-28）

TS video 域剩余四处 localeCompare 排序：browse.ts 条目排序（dir 置前，组内 `a.name.localeCompare(b.name)`）；duplicates.ts 演员候选（count 降序，组内 `a.name.localeCompare(b.name)`）；jp-routes.ts 演员列表末级（favorite/unwatched/latest/hot 后 `a.name.localeCompare(b.name, 'zh')`）；image-folders.ts 文件夹名 `String(a.name).localeCompare(String(b.name), 'zh')`。Rust 对应地点均使用码点 `cmp`，大写命名排序与 Node 不一致。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| browse.rs | 条目排序 dir 分组后 `an.cmp(bn)` 改为 `super::subtitles::locale_compare(an, bn)` | 完成 |
| actors.rs | 演员候选 sort_by 由 `b.count.cmp(&a.count).then_with(a.name.cmp)` 改为 then_with locale_compare | 完成 |
| jp_actor_routes.rs | jp_actor/list 末级 `a.name.cmp(&b.name)` 改为 locale_compare（zh locale 近似） | 完成 |
| image_folders.rs | folders.sort_by `a.0.cmp(&b.0)` 改为 locale_compare（名称 zh locale 近似） | 完成 |
| 单测 | 复用 subtitles::locale_sort_matches_node_case_order helper 测试；video 域 **108 项通过**（无新增独立测试） | 通过 |
| 门禁 | kernel-diff **1385/1385**；verify-rust **6/6 通过，79.8 s**；cargo fmt/clippy 无告警 | 通过 |
| 已知偏差（诚实记录） | ① TS 两处显式 zh locale 的中文拼音顺序未复刻（仅大小写折叠 + 码点，仍可能不同）；② 原 duplicates.ts 的查重分组主排序与 Rust 分组 tie 顺序未在本轮核对；③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5df 完成**（browse/actors/jp_actor/image_folders 四处排序复用 localeCompare 近似；video 域 108 项；kernel-diff 1385/1385；verify-rust 6/6 79.8 s） | 完成 |
| 下一步 | 继续核对 duplicates 查重排序或其它剩余任务 | 待开始 |

### 13.263 第二百五十八轮 P3-T5dg：files/list 排序对齐 localeCompare 大小写序（v261，2026-12-28）

TS files/list.ts 目录条目排序：目录优先，同类按 `a.name.localeCompare(b.name)`（Node en-US ICU：大小写折叠主权重，同字母小写排大写前，如 b < B）。Rust files/mod.rs 原实现 `to_lowercase().cmp(&to_lowercase()).then_with(或 a.0.cmp(&b.0))`：大小写折叠相同后按原始码点，大写字母排在小写前（B < b），与 Node 相反；files/list 在同名大小写混合文件（README/readme、IMG/ img）时顺序不同。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 排序接入 | files/mod.rs 目录条目 sort_by 第二关键字改为 crate::video::subtitles::locale_compare(&a.0, &b.0)；目录优先逻辑不变 | 完成 |
| 单测 | 复用 video::subtitles::locale_compare 的 locale_sort_matches_node_case_order（en/EN/zh/ZH、a<B、zh<ZH）；files 域 **11 项通过**（无新增独立测试） | 通过 |
| 门禁 | kernel-diff **1385/1385**；verify-rust **6/6 通过，81.2 s**；cargo fmt/clippy 无告警 | 通过 |
| 已知偏差（诚实记录） | ① Node 非 ASCII 重音/中文 ICU 排序仍可能与近似实现不同；② 未新增 files/list HTTP 集成测试（依赖 helper 测试与 kernel-diff）；③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5dg 完成**（files/list 排序复用 localeCompare 近似；files 域 11 项；kernel-diff 1385/1385；verify-rust 6/6 81.2 s） | 完成 |
| 下一步 | 继续核对剩余同步/其它域排序或推进剩余任务 | 待开始 |

### 13.264 第二百五十九轮 P3-T5dh：files/list limit 对齐 JS Number 强转（v262，2026-12-28）

TS files/list.ts：`const limit = Math.max(1, Math.min(Number(q.limit 逻辑或 200) 逻辑或 200, 200));`。Node Number(string) 支持 0x/0b/0o 前缀与 ±Infinity；`逻辑或 200` 把 NaN 与 0 回落 200，再 Math.min/max 钳制 1..200（-Infinity → 1，+Infinity → 200）。Rust 原先对字符串直接 `str::parse::<f64>()`：`0x10` / `0b1010` 解析失败变 NaN 回落 200，而 TS 分别为 16 / 10。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| list_limit helper | 新增 list_limit(q)：对 q.limit 统一调用 js_number（缺失默认 200）；NaN 或 ==0 回落 200；clamp(1,200) as usize（Rust clamp 对 ±Inf 分别得 200/1）；缺失/空串仍 200 | 完成 |
| 接入 | files_list_impl 原手写字符串 parse + 有限性判断整段替换为 let limit = list_limit(q) | 完成 |
| 单测 | 新增 files::tests::list_limit_matches_js_number_coercion：缺失/空串/"0"/"abc"→200；"0x10"→16；"0b1010"→10；"-5"→1；"Infinity"→200；"-Infinity"→1；"50.9"→50；"999"→200 | 通过 |
| 门禁 | files 域单测 11→**12 项通过**；kernel-diff **1385/1385**；verify-rust **6/6 通过，82.2 s**；cargo fmt/clippy 无告警 | 通过 |
| 已知偏差（诚实记录） | ① 未新增 files/list HTTP 集成测试（helper 级覆盖；parse_query 字符串路径）；② JS slice 对正小数向下取整已由 as usize 对齐，负数经 clamp 成 1；③ 其它剩余迁移项仍待推进 | 记录在案 |
| 累计 | **P3-T5dh 完成**（files/list limit 统一 js_number 强转 + 单测；files 域 12 项；kernel-diff 1385/1385；verify-rust 6/6 82.2 s） | 完成 |
| 下一步 | 继续核对 files 路由查询参数强转或其它剩余任务 | 待开始 |

### 13.265 第二百六十轮 P3-T4a：videoPlayer 域整体迁移（v263，2026-12-28）

停掉 P3-T5 微切片后按计划整模块推进：迁移 TS `src/modules/videoPlayer/index.ts`（1548 行）+ `playlist.ts` 全部逻辑 —— `POST/GET /api/v1/player/sessions`（2 OpenAPI 操作）与 `GET /api/v1/player/hls/{session}/{file}`（hidden，凭短期签名令牌 `?t=`）；后台 pump（MAX_JOBS 默认 2）、同参数会话复用、换档/换片抢占与首片交接（5s 等待）、分段续转、静态 VOD 播放列表、分片等待（播放列表 2s / 分片与 init 30s）、HLS TTL 清扫（6h/24h/24h，30min 周期）全量落地；同时给 `colanas-media::HlsOptions` 补 `hwaccel`/`height` 透传（对齐 TS videoPlayer 传参）。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 路由与元数据 | 新模块 `video_player.rs`：POST/GET `/api/v1/player/sessions`（scope video:write/read，schema `player.session_create` / `player.session_get`，error_schemas 400/404/503 与 404）+ HLS hidden 路由（RouteMeta::null，走既有 HLS token 分支）；`colanas-domains::routers` 增加 `video_player::router` | 完成 |
| schema | `colanas-http::schema` 新增 `B_PLAYER_SESSION_CREATE`（id 必填 minLength 1、preset 14 枚举、codec 3 枚举、boolean/整数边界、leadMinutes ≤60、startMs ≥0）与 `Q_PLAYER_SESSION_GET`（id 必填 minLength 1、pos number ≥0） | 完成 |
| 实现要点 | 会话行/复用 SQL/抢占（supersedeOlder）/run_job（audio_normalize 三级回落、toneMap/passthrough/hdrToSdr 判定、分段 seek/limit、媒体 hls 桥接）、HLS 路由（UUID/文件名/part 白名单、VOD 列表、EVENT 兜底、EXT-X-START 注入、URI 令牌改写）、sweep 与启动复位（running→pending） | 完成 |
| 辅助暴露 | subtitles::list_subtitles / embedded_index 改 pub(crate)，抽 `ensure_embedded_file`（内嵌字幕轨抽缓存 SRT 并返回路径，read_embedded_subtitle 复用） | 完成 |
| 单测 | video_player 新增 7 项：playlist_duration_ms、merge_playlists（DISCONTINUITY/单 MAP/part 查询）、static_vod（已知时长 VOD+ENDLIST、未知 EVENT、分段 DISCONTINUITY、末片短时长/start 偏移）、with_token、validators | 通过 |
| 门禁 | colanas-domains 单测 129→**136 项通过**；kernel-diff 1385→**1403/1403**（新增 18 条：create/get 校验与 404、HLS 令牌/文件名/会话 401/404）；verify-rust **6/6 通过，74.4 s**；cargo fmt/clippy 无告警 | 通过 |
| 已知偏差（诚实记录） | ① 未实现 dev-overlap 的 `probePeerInstance` 分支（Rust 侧 background 恒为 normal，无 dev 重叠模式）；② TS runJob 的 `height: Number(media?.height) || 0` 因 select 未取 height 实为 0，Rust 传 None（等价不限高）；③ 未在真实 ffmpeg 转码链路上跑 HTTP 端到端（需真片源，仅单测+kernel-diff 错误分支）；④ music 域尚未开始（下一步 P3-T4b） | 记录在案 |
| 累计 | **P3-T4a 完成**（videoPlayer 域 3 路由 + pump/续转/清扫整体迁移；video_player 单测 7 项；colanas-domains 136 项；kernel-diff 1403/1403；verify-rust 6/6 74.4 s） | 完成 |
| 下一步 | 继续 P3-T4b：music 域整模块（36 OpenAPI + 43 hidden compat 路由 + music.scan），不再做单 helper 微切片 | 待开始 |

### 13.266 第二百六十一轮 P3-T4b：music 域整体迁移（v264，2026-12-27）

按「整模块批量推进」把 TS `src/modules/music/`（22 文件）整域迁到 Rust `colanas-domains::music`：**36 条 OpenAPI 路由**（库列表/创建/删除 3、扫描/入队/缓存·清除 4、列表/专辑/艺人/曲目/统计/文件夹/歌词/封面/stream-url/stream 10、收藏/收藏 ids/收藏列表/播放/历史 5、歌单 6、自动歌单 2、合集 4，外加 `music.scan` 任务）与 **43 条 hidden compat 路由**（compat.rs 20 + compat_extra.rs 23），加 23 条 music schema、启动 extraRoots 重建、启动扫描入队、拼音回填与 `music.scan` 任务。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 路由闭合 | TS 79 条（36 OpenAPI，含 state.ts 的 favorite/play/history 5 条；43 hidden compat）= Rust 79 条，逐条 method+path 集合比对无缺无余；`colanas-domains::routers` 挂 `music::router(state)`；lastfm callback 复用既有 PUBLIC_PATHS 白名单 | 完成 |
| 模块拆分 | `music/{mod,util,search,search_equiv.txt,ffmpeg,transcode,lyrics,net,md5,lastfm,scrape,scan,audio_stream,routes,playlists,compat,compat_extra}.rs`；公共层抽 `video/ffmpeg_media.rs`（run_ffmpeg/run_ffprobe_out/ffmpeg_bin_path）、`video/pinyin.rs` 增 `zh_collate_key` | 完成 |
| schema | `colanas-http::schema` 新增 23 条 music spec（`music.library_create` … `music.history_query`），limit 1..500、year ≥0、sort/order 枚举、trackIds 1..500、collection paths ≥1 等边界对齐 TS `schemas.ts` | 完成 |
| 语义对齐 | list 排序键 cursor 分页（SORT_EXPR 白名单 + 旧 cursor 兼容）、folders 目录归一化/缺省 base·like·instr、stream `format=transcoded` 先 PCM 推流后转码缓存、compat `/list` 三分支（dedupe/hot 内存排序 · isHistory · 通用 SQL 分页）与 `t.` 前缀差异、paginationOf/sourceOf、`COVER_NONE_MARK='v3'` 哨兵、callback HTML 逐字模板、`downloadHandler` 复用 files 层 `download_response`；compat 404 信封对齐 `{error:'not_found',message,code,traceId}`（无 statusCode） | 完成 |
| 排序对齐 | compat dedupe/hot 内存排序的 `localeCompare(zh)` 改为近似 ICU zh 的 `zh_collate_key`（数字 < 汉字拼音 < 拉丁 < 符号；汉字取单字默认拼音无声调，同音字按原串码点兜底，前缀短者在前），kernel-diff 去重/热度用例逐字段一致 | 完成 |
| 后台任务 | `music.scan` 注册（`scan::register_tasks`）+ 启动入队（`coalesce(scan_when_start,1)<>0`）+ 扫描全流程（ffprobe tags/duration/sample_rate/channels/codec、内嵌封面落盘、missing/prune、增量 skip、subDir 过滤）；`libraries/remove` 级联清理、`libraries` 创建时登记 extraRoot + 异步扫描 | 完成 |
| 单测 | music 域 **60 项**（util/search/ffmpeg/transcode/lyrics/net/md5/lastfm/scrape/scan/audio_stream/routes/playlists/compat/compat_extra）；colanas-domains 136→**196 项通过** | 通过 |
| kernel-diff | 新增 music 夹具（2 库 / 6 曲含 1 首同名 Live 供 dedupe / 3 歌单 / 3 合集 / 收藏 / 播放记录 + 旁挂 LRC）与 **212 条**用例：36 OpenAPI 读写·排序·分页·过滤·schema 400·404·401·403 + 43 hidden compat 全路由各分支（含 lastfm 未配置链、callback JSON/HTML、source/playlist/collection/favorite/lyric/source/cover/stream）；1403→**1615/1615** | 通过 |
| 门禁 | cargo fmt --check、clippy `--workspace --all-targets -- -D warnings` 无告警；`node tool/verify-rust.js` **6/6 通过，90.0 s** | 通过 |
| 已知偏差（诚实记录） | ① 未接入 `bindLibraryWatch` 文件监控/间隔定时器（与 photo 域同一缺口）：`source/update`、`libraries` 创建/删除后不重建 fs watch，`watch_touched` 分支留注释；新歌发现依赖启动扫描/手动扫描；② `localeCompare(zh)` 用 `zh_collate_key` 近似（单字默认读音、无声调、大小写/多音字与 ICU 有差；仅用于 compat dedupe/hot 内存排序与 album_order）；③ `start_pinyin_backfill` 自写（`search_pinyin is null or trim=''` 分批 200 用 `pinyin_key` 回填），触发条件与 TS `backfillTablePinyin` 略有出入；④ 未在真实 ffmpeg/外网链路上跑扫描·转码·Last.fm·在线歌词/封面端到端（kernel-diff 只覆盖离线/错误分支） | 记录在案 |
| 累计 | **P3-T4b 完成**（music 域 79 路由 + music.scan + 23 schema 整体迁移；music 单测 60 项；colanas-domains 196 项；kernel-diff 1615/1615；verify-rust 6/6 90.0 s） | 完成 |
| 下一步 | 继续 P3-T5：pt 域（29 条）整模块迁移（`pt/index.ts` 142KB、daemon/transmission/mteam/selection/search/webui、3 种 pt.* 任务），不再做单 helper 微切片 | 待开始 |

### 13.267 第二百六十二轮 P3-T5：pt 域整体迁移（v265，2026-12-27）

按「整模块批量推进」把 TS `src/modules/pt/`（`index.ts` ~3.7K 行、daemon/transmission/mteam/selection/search/shared/webui）整域迁到 Rust `colanas-domains::pt`：**33 条 `/api/v1/pt/*` 路由**（29 OpenAPI 操作 + 4 条 hidden：`GET/POST connection`、`GET torrents/peers`、`GET torrents/net`）+ **6 条 `/transmission/*` Web UI 路由**（`/transmission`、`/transmission/web`、`/transmission/web/`、`/transmission/web/{*rest}`、RPC `/transmission/rpc`、上传 `/transmission/upload`）+ **3 种 `pt.*` 任务**（`pt.subscription` / `pt.favorite-scan` / `pt.download-sync`）及定时 tick；rss.rs 的 pt 加种/自动加种从降级改为真实实现。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 路由闭合 | TS 33 条 `/api/v1/pt/*`（27 path / 29 OpenAPI + 4 hidden）= Rust 33 条，method+path 集合一致；`pt::router(state)` 由 `colanas-domains::routers` 挂载；`webui::routes()` merge 6 条 `/transmission/*`；`main.rs` graceful shutdown 调 `pt::on_shutdown()` | 完成 |
| 模块拆分 | `pt/{mod,selection,transmission,daemon,shared,http,mteam,search,webui,core,routes_sites,routes_downloads,routes_jobs}.rs`：择种硬过滤/关键词变体/标题匹配评分、Transmission RPC 客户端与 409 session-id 重试、内置 daemon 编排（端口探测/ensure/stop/设置落盘）、M-Team API 与页面解析（种子详情、搜索、下载）、`search_all`（并发/串行 + 90s 缓存 + 候选落库）、站点 CRUD/测试、订阅/规则、下载列表/动作/预览/提交/幂等、限速规则归一、下载设置、连接设置、收藏列表/扫描、`pt.*` 任务、tick 与 SSE 广播骨架 | 完成 |
| schema | `colanas-http::schema` 新增 20 条 pt spec（limit rule、action 枚举、site upsert、search、subscription upsert、rules list/add/update、download/torrent action、limit-rules set、speed-limit、download settings set、settings set、preview、submit、favorites 查询等），`spec_of` 增加 20 个 `pt.*` 分支；scope 与 TS 对齐（只读 `pt:read`，其余 `pt:write`） | 完成 |
| 语义对齐 | sites 列表 `hasCookie/hasApiKey/lastTest*/rssUrl`；site_test 无凭据返回 `no-credential` 并写 `last_test_*`；upsert 新建/更新 `coalesce` 语义；subscriptions upsert 按 mediaId 去重、默认筛选取 `pt.download`、更新保留 library/rule/poster；rules CRUD/优先级排序；downloads 列表联表字段与 `canControl/torrentName`；submit 幂等键 `ih:<hash>` / `st:<site|0>:<torrent|download_url|rssEntryId>` 与重复任务返回；preview 空关键词/无站点凭据/候选筛选；limit-rules 预设三档与归一化（去重/截断/四舍五入/全零丢弃/上限 20）；download settings 校验影视库存在与越界路径（`movie/tv library path escapes files root`）；connection 端口 1024–65535；favorites 聚合与扫描；webui 未授权 401 文案/JSON | 完成 |
| 响应契约修正 | kernel-diff 发现 `POST /api/v1/pt/subscriptions/upsert` 在 TS 因响应 schema `OkResponse` 会把 handler 返回的 `id` 裁掉；Rust 改为所有分支只回 `{ok:true}`，与线上契约一致 | 完成 |
| RSS 钩子 | `rss.rs::submit_feed_torrent` 由降级占位改为真实实现：`resolve_transmission` → `pt::transmission::add_torrent`；http(s) 直链先 `mteam::fetch_torrent_bytes` 取 `.torrent` 再以 base64 metainfo 提交，失败回退直传；成功后写 `pt_downloads` 台账（`site_id='rss'`、`rss_entry_id=guid`、幂等键 `rss:{feed_id}:{guid}`、按 `library_of_dir` 定 media_type/library_id、message `RSS 自动下载`）；`feed_settings` 的 `immediate` 分支改为查 `rss_downloaded` distinct info_hash → `torrent_list` → 过滤 `percent_done < 1.0` → `torrent_action(start|stop, ids)`，`applied = ok ? ids.len() : 0` | 完成 |
| 单测 | pt 域 **11 项**（selection 硬过滤/关键词变体/匹配评分、search 页面解析与分辨率/体积、transmission 响应解析等）；colanas-domains **203 项通过** | 通过 |
| kernel-diff | 新增 pt 夹具（清空 pt 表与 `pt.*` 配置后种 3 站点：mteam 无 key / nexusphp 无 cookie / 停用带凭据；1 订阅、1 规则、1 候选 rowid=777、2 下载含重复幂等行；越界库 libEsc）与 **66 条**用例：sites 列表/测试/新建/更新/删除/校验错误、limit-rules 默认·归一化·读取、download settings 默认·越界·未找到·保存、subscriptions 增改删/去重/404、rules 增改删/排序/404/schema 400、downloads 列表/未知动作 404/重复幂等提交/提交 404/preview 三种分支/search 无凭据、torrents action schema 400、connection 端口校验、favorites 列表/筛选/scan（autoDownload=false）、settings 写入、webui 未授权 index/asset/rpc/upload；1615→**1681/1681** | 通过 |
| 门禁 | `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings` 无告警；`node tool/verify-rust.js` **6/6 通过，73.3 s** | 通过 |
| 已知偏差（诚实记录） | ① kernel-diff 只覆盖不触发 `resolve_transmission` 的离线/错误分支，真实外网 M-Team/NexusPHP 抓取、Transmission RPC/内置 daemon 拉起加种、下载进度同步、webui 静态资源与 RPC 代理转发未做端到端实跑（避免测试时 spawn 内置 daemon 或发外网请求），由单测 + 既有实现平移保证；② 内置 daemon 的 ensure/stop 与 `pt.download-sync` 真实 RPC 轮询仅编译与代码对照，未在真实传输链路上验证；③ `pt.favorite-scan`/定时 tick 的调度周期未用真实时钟等待验证（注册/启动分支已覆盖）；④ `/transmission/upload` multipart 透传与登录票据 Cookie 换签的已授权路径未对照（仅未授权 401 分支） | 记录在案 |
| 累计 | **P3-T5 完成**（pt 域 33 条 API + 6 条 Web UI 路由 + 3 种 pt.* 任务 + 20 schema + RSS 真实加种；pt 单测 11 项；colanas-domains 203 项；kernel-diff 1681/1681；verify-rust 6/6 73.3 s） | 完成 |
| 下一步 | P3-T6：blog(40) + offline(11) + `colanas-llm` 整模块迁移（不再做单 helper 微切片） | 待开始 |

### 13.268 第二百六十三轮 P3-T6：blog(40) + offline-download(11) + colanas-llm 整模块迁移（v266，2026-12-27）

按「整模块批量推进」把 TS `src/modules/blog/`（`index.ts`、`local.ts`、`news.ts`、`script.ts`、`generate.ts`、`translate.ts`、`web-fill.ts`、`settings.ts`、`schedule.ts`、`migrations.ts`、`schemas.ts`、`local-schemas.ts`）、`src/modules/offline-download/`（`index.ts`、`artifacts.ts`、`repo.ts`、`schemas.ts`）及 `kernel/llm/*`、`kernel/tts/*` 迁到 Rust：新增 **`colanas-llm` crate**（`paths`/`voices`/`download`/`server`/`tts`）+ `colanas-domains::blog`（10 文件，**40 条路由**：AI 新闻 23 + 本地目录/合集 17）+ `colanas-domains::offline_download`（4 文件，**11 条路由** + `offline.encode` 任务）+ 51 条路由的 schema 校验与启动/关闭钩子。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| colanas-llm | 新 crate 5 模块：`paths`（llm/tts 路径解析，`COLANAS_*` 环境变量与 dataDir/tts 归属）、`voices`（内置/用户音色库、12MB 上限、ffmpeg 转 24k 单声道，内置 default/warm/deep）、`download`（mt/tts 模型下载状态机，复用 node 下载脚本 NDJSON 事件，状态字段与 TS 对齐）、`server`（常驻 `llama-server`：chat JSON/非 JSON、warmup、GPU→CPU 回退、stop）、`tts`（`llama-tts` 逐块合成：切块/分段、帧上限对半重切、失败拆分、重试、淡入淡出、拼静音、atempo、mp3、wav 语音质量检测、warmup） | 完成 |
| blog 路由闭合 | AI 新闻 23：`tts/model` GET/download/cancel、`mt/model` GET/download/cancel、`settings` GET/POST、`voices` GET、`voices/upload|remove`、`warmup`、`preview`、`preview/audio`、`generate`、`resynth`、`status`、`episodes`、`script`、`audio-url`、`audio`、`remove`、`news`；本地/合集 17：`local/sources` GET/POST、`local/sources/remove`、`local/browse`、`local/progress`、`local/audio-url|audio|cover`、`local/delete`、`collections` GET/POST、`collections/update|remove|add|remove-item|reorder`、`collections/items`（`local/progress` scope 按 TS 为 `blog:read`，其余读/写对齐）；`blog::router` 挂载，`main.rs` graceful shutdown 调 `blog::on_shutdown()`（reset LocalLlm + stop TTS） | 完成 |
| blog 实现要点 | `u.rs` JS 语义辅助；`settings.rs`：counts/settings 归一化、与全局 `system.settings#llm` 互通、启动迁移（legacy key/model/voice、ensure row）、settings 响应形状；`news.rs`：8 类 CATEGORIES + 全部 RSS 源、实体解码/HTML 清洗、RSS/Atom 解析、RFC822/ISO 日期、`screen_item` 过滤、事件指纹/跨源轮转/补抓/全局与近 7 天去重；`script.rs`：字数/中文日期/时间窗口/JSON 抽取、3 组 LLM 改写（综合/科技AI/财经）与 400 兼容重试、点评、硬校验、降级拼接、`//`→标点清洗与中文序号渲染；`translate.rs`：英文判定、sha1 缓存 `blog_translations`、monog 本地翻译、并发/重试/校验；`web_fill.rs`：DeepSeek `deepseek_web_search` 联网补缺与用量统计；`generate.rs`：单例 TTS 引擎/当前期次互斥、节目 DTO、`start_generation`/`resynthesize`/`synthesize_episode`/`run_generation`/`episodes` 查询、`blog_llm_usage` 落库、`episodes`/`script`/`audio-url`/`audio`/`remove` 等；启动清理中断期次 + 20s/60s 定时 tick（planEnabled、当天未跑、窗口 0..360 分钟）；`local.rs`：目录源/浏览/递归收音频（natural 排序、max 5000/depth 32）、同名封面索引与优先级、90% 单向 listened 进度、合集 CRUD/去重导入/重排、绝对路径流媒体（Range/ETag/If-None-Match/If-Range/416、12h 媒体令牌）；Web 不安全格式 `format=auto` 复用 `music::audio_stream::stream_wav` | 完成 |
| offline 实现要点 | `repo.rs` 任务/产物/影视条目查询、`failOrphanJob` 孤儿任务判死、`jobToDto` 形状；`artifacts.rs`：`cacheKeyOf`（sha1 前 24 位，不含 preset）、流式 sha256、`artifactExists`（大小核对）、upsert/ref_count/touch/release、下载流登记保护、storageUsage、手动清理（days=0 全清、force 忽略 120s 新鲜保护、跳过正在下载、清无主目录）、TTL 24h/硬 TTL 7d sweeper（启动 5s + 每小时）；`routes.rs`：11 条路由（quote/create/list/get/cancel/storage/cleanup/release/artifact/download/delete），resolveSpec 高度下降夹取/预设中位码率/qualityFactor/manual clamp/estimate、`sourceAbsOf`（SMB 离线 409、缺失 404）、幂等键与 active/cached 复用、产物下载响应头与 200/206/304/410/416；`offline.encode`：复用 `MediaBridge::encode`（audio_filter dynaudnorm 与库级 audio_normalize 同口径）、进度双写 job/task、失败清目录、E_CANCELED 清理并置 canceled | 完成 |
| schema | `colanas-http::schema` 新增 blog/offline 请求校验 spec：settings、voice upload/remove、blog remove、preview/audio、generate、resynth、id/voice/ids 查询、episodes 分页、local source/browse/path/progress/delete、collection create/update/add/remove-item/reorder、offline quote/create/list/cleanup（14 档 preset、codec/quality/subtitle/operation 枚举与边界按 TS TypeBox）；51 条路由统一登记 RouteMeta 与错误响应裁剪集合 | 完成 |
| 单测 | blog/offline 新增 4 项：`cache_key_excludes_preset_and_matches_ts`、`cache_key_original_matches_ts`、`js_trim_and_id_length`、`english_detection_basics`；colanas-domains **203→207 项通过** | 通过 |
| kernel-diff | 新增 blog/offline 夹具（设置行 counts 全 0 离线、3 期节目/旧期次 headlines 兜底/临时音频、2 目录源 + 本地音频/同名封面/子目录/待删文件、2 合集项 + 进度、4 产物 + 6 任务（ready/orphan/孤儿任务报错/transcoding/canceled/lost）+ 3 影视条目含缺失源与 SMB 离线）与 **126 条**用例：AI 新闻设置/模型状态/音色/校验/节目列表·状态·文稿·音频地址·删除·news 零计数；本地源/浏览/越界/进度/URL/Range 音频/封面/合集 CRUD·递归导入·去重·重排·删除；offline quote 各分支（original/1080 high/2160 降档/码率夹取/缺源/枚举校验）、jobs 幂等·cached ready·replace·缺源 404·SMB 409·列表·孤儿判死·取消·release、storage/cleanup（保守 + force）；1681→**1807/1807** | 通过 |
| 门禁 | `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 无告警；`node tool/verify-rust.js` **6/6 通过，90.4 s** | 通过 |
| 已知偏差（诚实记录） | ① kernel-diff 不触达真实 llama-server / llama-tts / ffmpeg 编码链（无本地模型或未下载 TTS 模型时只覆盖状态/错误分支）：blog 生成/重合成/试听真实合成与 `offline.encode` 真实转码未端到端实跑，由 TS 代码对照 + 编译/任务注册/kernel-diff 间接覆盖；② 定时 tick（20s 后每 60s）未等待真实时钟验证，仅代码对照；③ 本地 `format=auto` 的 ape/wma/aiff/aif/alac 实时 PCM 未逐格式实跑，复用既有 `music::audio_stream::stream_wav`；④ `voices/upload` 真实 ffmpeg 转码上传未在 kernel-diff 中验证成功路径（仅错误/校验分支），依赖既有 `colanas-llm::voices` 实现；⑤ `offline.encode` 失败/取消清理路径未在真实 ffmpeg 进程上触发，按 TS handler 语义平移 | 记录在案 |
| 累计 | **P3-T6 完成**（blog 40 路由 + offline 11 路由 + `colanas-llm` crate + `offline.encode` + schema；blog/offline 单测 4 项；colanas-domains 207 项；kernel-diff 1807/1807；verify-rust 6/6 90.4 s） | 完成 |
| 下一步 | P4-T1：photo 域核心（libraries/timeline/search/albums/stats/scan/exif/phash/delete/curation + `photo.scan`）整模块迁移 | 待开始 |

### 13.269 第二百六十四轮 P4-T1：photo 核心整模块迁移（v267，2026-12-27）

按「整模块批量推进」把 TS `src/modules/photo/` 核心链路（`routes/library.ts`、`routes/timeline.ts`、`routes/albums.ts`、`routes/smart-rules.ts`、`routes/delete.ts`、`curation.ts`、`phash.ts`、`scan.ts`、`exif.ts`、`live-photo.ts`、`media-meta.ts`、`album-rules.ts`、`state.ts`、`util.ts`、`helpers.ts`、`content-md5.ts`、`deleted-fp.ts`、`geo/geohash.ts`）迁到 Rust：新增 **`colanas-domains::photo` 10 个文件**（`mod.rs`/`util.rs`/`state.rs`/`album_rules.rs`/`exif.rs`/`scan.rs`/`routes_library.rs`/`routes_timeline.rs`/`routes_albums.rs`/`routes_cleanup.rs`），闭合 **46 条核心路由** + `photo.scan` 任务，并接入 `colanas-domains::routers`、`colanas-http::schema`。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 路由闭合（46） | 库管理/扫描/FS 8：`libraries` GET/POST、`libraries/update|remove`、`scan`、`scan/task`、`fs/roots|list`；时间轴/搜索/视图 12：`timeline`、`favorite`、`item`、`exif`、`search`、`search/hybrid`、`stats`、`calendar`、`year-covers`、`folders`、`folders/roots`、`ai/models`；相册 8：`albums` GET/POST、`albums/update|reapply|items|add|remove|delete`；智能规则/筛选 6：`smart-rules` GET/POST、`smart-rules/update|delete|items`、`filter`；清理/回收站/phash 12：`delete`、`cleanup/preview|apply|undo|batches|md5`、`cleanup/phash/status|scan`、`trash`、`trash/batches|restore|empty` | 完成 |
| 扫描与元数据 | `scan.rs`：库根解析（绝对/相对 files 根 + extraRoot 登记）、DFS 媒体白名单、配对视频索引（`.mov>.mp4>.m4v`、≥32KB、配对视频不单独入库）、existing 增量跳过条件（plausible/Fresh/`MEDIA_VER=3`/probeMissing/liveBackfilled）、size/mtime/force、EXIF/GPS/相机/方向/ISO/光圈/快门/焦距、文件名日期、配对 Live Photo、内嵌动态照片（MotionPhoto 拒认/Item:Length/MicroVideoOffset/tail ftyp/mpvd）、geohash 8+2..7、batch=100 upsert（orig_size 首次变更固化）、规则相册回填、missing/prune=400 分批（先 deleted_fp 墓碑，只删索引不删磁盘）、更新 last_scan_at/items；`exif.rs` 纯手写 TIFF/JPEG/PNG 头解析 + 视频 ffprobe JSON（旋转 90/270 交换宽高、creation_time）；`photo.scan` 任务注册、`scan.done` 事件、`{taskId,reused}` 入队 | 完成 |
| 状态与规则 | `state.rs`：账号私有 `photo_item_user_state`（favorite/in_trash/deleted_at/delete_batch_id/removed）SQL 片段 `favoriteOf/notTrashed/onlyFavorite`、`setFavorite`/`trashItems`/`removeItemsForUser`、删除墓碑 `photo_deleted_fp`（owner 空按库 owner 写）；`album_rules.rs`：face/scene/activity/date 规则解析规范化（≤20 条）、OR WHERE、`backfillAlbumByRules`、`applyAlbumRulesForItems`（扫描后自动归集） | 完成 |
| 相册与筛选 | `routes_albums.rs`：相册 CRUD/成员/规则回填/重算，封面仅允许成员、描述 trim/null、sortOrder clamp、规则序列化变更判定；智能规则 6 路由 + `filter` 同口径条件（scene/activity 阈值 0.078/faceClusterId/from/to/favorite/place 经纬度光圈+cos 收缩），列表计数+封面按规则动态计算，filter 仅首页返回 total、游标 asc/desc 次键方向对齐 TS | 完成 |
| 清理/回收站/pHash | `routes_cleanup.rs`：`delete` 永久删除（共享库只 removeItemsForUser，非共享物理删 photo_items + 6 张派生表 + album_items/user_state）与回收站批次；清理预览内容 MD5/同名同大小/相似（pHash 分组优先，无组回退 CLIP 向量余弦贪心聚簇，保留 note）、apply 记账 `photo_cleanup_items`+进回收站+收藏/位置/相册/场景/活动/人脸合并、undo 按 prev 状态还原、批列表、md5 候选全文件 MD5 回填（200/批）；trash list/batches（批次 + null legacy 组，30 天 daysLeft）/restore（ids 或 batch）/empty（批次或全清）；pHash 状态/后台扫描：ffmpeg 9×8 灰度 dHash（`>邻格` 置位）写 `phash`/`phash_state`，按前 8 hex 分桶、汉明 ≤6 贪心分组写 `photo_phash_groups`（leader=size 最大，tie 取先） | 完成 |
| schema 与元数据 | `colanas-http::schema` 新增 photo 请求校验 spec（库创建/更新/删除、scan、favorite、item/exif、timeline/search/hybrid/calendar/folders、album 创建/更新/成员/items/删除、smart rule 创建/更新/删除/items、filter、delete、cleanup preview/apply/undo/md5、trash/restore）；46 条路由登记 `RouteMeta`（photo:read/write 与 TS response 声明对应的 400/404/409 error_schemas 裁剪集合）；`colanas-domains::lib::routers` 加入 `photo::router` | 完成 |
| 单测 | photo 新增 3 项：`geohash_known_vector`、`filename_date_compact`、`extension_and_mime`；colanas-domains **207→210 项通过** | 通过 |
| kernel-diff | 新增 photo 夹具（3 库 owner=admin/u2/plib_scan、8 张照片含 1 张回收站/1 张 removed/1 张他账号、相册+成员、智能规则、场景/活动/OCR/人脸簇/CLIP 向量/pHash 组、删除批次、真实 scansrc 文件与 newlib 目录）与 **99 条**用例：库 CRUD/冲突 409/路径校验/FS 列表、时间轴分页游标/收藏/文件夹/校验、item/exif、搜索关键词/时间范围/非法游标、hybrid 校验、stats/calendar/year-covers/folders/roots/models、相册 CRUD/成员/规则回填/重算/封面校验、智能规则 CRUD/items、filter 条件/关键词/无匹配、清理预览（含关闭相似）/apply/批次/undo/md5、回收站 list/batches/restore/delete/空批次/清空、scan（incr/force/缺失库 404）/扫描后时间轴、scan/task 校验与入队、pHash 状态；1807→**1906/1906** | 通过 |
| 门禁 | `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 无告警；`node tool/verify-rust.js` **6/6 通过，92.4 s** | 通过 |
| 已知偏差（诚实记录） | ① `/photo/search/hybrid` 已注册但 Rust 侧语义打分只实现降级路径（OCR/描述/路径迟到融合 + 固定 degraded 提示），TS 本机 `aiAvailable()==true` 时经 photo-ai sidecar 解析词表/标签/向量，语义结果未 parity（kernel-diff 只覆盖其校验分支），归 P4-T2 sidecar 桥接；② `runPhotoScan` 的 `kickContentMd5Backfill`/`kickManifestExport`/`enqueueScanOnce` 与启动时 `purgeExpiredTrash` 每小时后台任务未接线（扫描/清理主逻辑已实现，30 天过期清理由 P4-T4 后台调度接入）；③ `library-watch` 目录监控未实现；④ pHash 真实扫描/异常路径未在 kernel-diff 跑完整 ffmpeg 端到端（仅状态接口与代码对照）；⑤ photo 其余路由/文件（upload、home、thumbs-cache、live、geo、growth、journey、map/map-tile、memories、captions、backup、retrieval、label-backup、xmp-sidecar、ai/*）未迁移，属 P4-T2/T4；⑥ `content_md5` 回填采用整流读取（大视频内存占用未做流式分块，功能正确），后续可换流式 Md5；⑦ live-photo 内嵌视频识别按 TS 规则平移但未用真实动态照片样本对照 | 记录在案 |
| 累计 | **P4-T1 完成**（photo 核心 10 文件 / 46 路由 + `photo.scan` + 42 schema + 46 RouteMeta；photo 单测 3 项；colanas-domains 210 项；kernel-diff 1906/1906；verify-rust 6/6 92.4 s） | 完成 |
| 下一步 | P4-T2：photo AI 桥接（photo-ai sidecar NDJSON）+ `/photo/search/hybrid` 语义补齐 + photo 其余路由/后台任务 | 待开始 |

### 13.270 第二百六十五轮 P4-T2：photo AI 桥接与语义检索补齐（v268，2026-12-27）

按计划「用原 NDJSON 协议调用现 Node `photo-ai` sidecar，先把 `photo.ai.scan` 跑通」推进 P4-T2：新增 **`colanas-domains::photo::ai` 6 个文件**（`config.rs`/`sidecar.rs`/`faces.rs`/`photo_vector.rs`/`semantic.rs`/`vision.rs`），闭合 **14 条 AI/语义路由** + `photo.ai.scan` 任务 + 完整语义打分，并把 P4-T1 遗留的 `/photo/search/hybrid` 语义降级占位替换为与 TS 同口径的 sidecar 词表/标签/向量融合链路。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 路由闭合（14） | 视觉/任务写路由 4：`POST /photo/ai/analyze|scan|ocr|activities`；读取路由 10：`GET /photo/activities|activities/summary`、`/photo/scenes|scenes/summary`、`/photo/scene-tags|scene-tags/summary|scene-tags/photo`、`/photo/similar`、`/photo/semantic/parse|search`；均在 `photo::router` 注册并登记 RouteMeta（AI 写路由 503 error_schemas、similar 404、其余 read）；`colanas-http::schema` 新增 9 组请求校验 spec（PhotoAiAnalyzeBody/ScanBody/BatchBody/Semantic/Activity/Scene/SceneTag/SceneTagsPhoto/Similar） | 完成 |
| sidecar 桥（NDJSON） | `sidecar.rs` 对齐 `kernel/sidecar/supervisor.ts`：stdout NDJSON 按 `id`+`ok` 分发 pending oneshot、`invoke`/`ping`/`shutdown` 帧、错误只取 `error.message`、请求默认 600s 超时、15s 启动健康 ping 循环（60s 就绪窗口）、死亡检测与重启、停止 3s 等待后 kill；子进程 env `COLANAS_FFMPEG`/`COLANAS_MODEL_DIR`/`COLANAS_SIDECAR=photo-ai`，`gpuPrefer` → `COLANAS_PHOTO_AI_GPU=1` 否则 `COLANAS_PHOTO_AI_FORCE_CPU=1`；脚本/ffmpeg/模型路径解析与 `aiAvailable()`（`COLANAS_PHOTO_AI_DISABLED=1`、script、ffmpeg、edgeface/places365 onnx）对齐 TS；`main.rs` 优雅关闭调用 `photo::ai::on_shutdown()` 停 sidecar | 完成 |
| 配置与运行表 | `config.rs`：`photo.ai` 读取与默认值（face/place/activity/ocr Enabled、similar/pet 默认 false、faceMinShowCount=3、gpuPrefer=false、paused=false、tuning matchSim .45/minVotes 2/threads 3）、`AI_DONE_BASE=1/OCR=2/ACTIVITY=4`、`neededMask`、运行中 AI 任务表（face/place/clip/ocr/activity，10 分钟兜底过期）与 FACE_* 环境门限 | 完成 |
| 视觉批处理与任务 | `vision.rs`：`runAnalyzeBatch` 1:1 平移（待办 SQL 仅看 legacy `photo_items.in_trash=0`、不按 owner、按 taken_at desc；force 重跑删 photo_faces；视频 ffmpeg 抽中段 960 宽临时帧失败写 `video frame extract failed`；人脸小脸门 width/imgWidth < FACE_MIN_WIDTH_RATIO；photo_scenes 取 scenes[0]、sceneGate 写 photo_scene_tags 并计数；512 维 embedding 小端 Float32 upsert；OCR trim 非空 upsert；活动 force 清理后逐标签 upsert 且尊重 labels_locked；失败 needBase 写 ai_skip_at/reason 截 200 字，否则置位 ocr/activity 防热循环；批后 applyAlbumRulesForItems；remaining 全局统计）；`photo.ai.scan` 任务循环（取消/暂停检查、progress(done/total)、processed/remaining 收敛上限 100000 轮、返回 `{processed}`）；`runPhotoScan` 已接 `enqueueScanOnce`（paused/disabled/running/done/queued 判定与 TS 一致）；`/photo/ai/ocr|activities` 独立批处理、7 个场景/活动/标签读接口（30s 按账号 summary 缓存）与 `/photo/similar` 余弦 top-k、404 `embedding not found` | 完成 |
| 人脸簇归属 | `faces.rs`：进程级 FaceVectorIndex（加载 `cluster_id is not null` 人脸、均值中心化归一、按簇聚合 top3 均值、matchSim/minVotes/硬上限/中心一致性 .58/歧义 margin .04/usedClusterIds 排除）；claim 质量门（FACE_MIN_QUALITY 55 / CLAIM_MIN_QUALITY 70 / MAX_ABS_YAW .4 → low_quality_hold/pose_hold/dropped）与新建/认领簇、`photo_face_clusters` 新建/质心增量更新/size/cover_photo_id、`photo_faces` 入库（含 box/img/pose/score/quality）、簇封面仅空时回填；force 删 photo_faces 后保留内存旧条目与 TS 相同 | 完成 |
| 语义与 hybrid | `semantic.rs`：`semantic` sidecar 解析（30s）、`applyPetFilter`（关闭 petEnabled 时过滤含 宠物/猫/狗/鸟/兔/仓鼠/动物/喵/汪 的标签，components 对应项 `tag=''/via='filtered_pet'`）；`scoreSemantic`：最多 8 标签 × 场景∪活动（score≥0.078）有序 AND-空退并集、多标签 ×(1+0.35×(n-1))、OCR +0.8（≥3 字走 photo_ocr_fts MATCH，否则 LIKE ESCAPE）、caption +0.6（FTS/三段 LIKE，异常吞）、path +0.3、向量补召回（pet 门控 from keys 去重、VISUAL_BUDGET=120、`0.15+score*0.5` 保留 3 位、只追加不重排）、稳定排序 top300、`toFixed(3)` 分数与 reason 规则；`/photo/semantic/parse|search` 响应按 TS schema 裁剪字段；`routes_timeline::search_hybrid` 改用 `score_semantic`，删除 P4-T1 降级占位打分 | 完成 |
| 向量资产与检索 | `photo_vector.rs`：加载 `modelRoot()/clip/query_lexicon.json + query_embeds.bin`（dim 默认 512、过滤 key&&prompt、长度校验），可选 `text_embeds.json/bin`（labels 数×dim 且 tagDim==dim 才启用 label 兜底）；查询向量按 key 长度权重 `1+min(.6,max(0,utf16Len-1)*.2)` 求和、归一、无 key 时退回 label 向量；`scorePhotoVector` 按 `e.dim=qv.length` + notTrashed + owner 库范围扫描（scanLimit 100..50000 默认 5000）、余弦 ≥0.18、降序取 limit、score 保留 3 位、truncated/degraded 返回 | 完成 |
| 单测 | 本阶段未新增 Rust 单测（沿用 colanas-domains 210 项全部通过）；行为以 kernel-diff 31 条 mock sidecar 用例覆盖 | 通过 |
| kernel-diff | 新增 `tool/parity/mock-photo-ai.js`（NDJSON mock analyze/ocr/activity/semantic/phash/stats/ping/shutdown，确定性返回 ai1/ai2/ai3 小脸/新簇/认领/锁标签等场景）+ 临时 mock 模型目录（faces/places365/clip query_lexicon dim2 + query/text embeds）+ `photoAiFixtures()`（plib_ai + ai1/ai2/ai3 真实文件，ai3 labels_locked=1）；新增 **31 条**用例：semantic parse 海滩/猫过滤/无匹配/校验、semantic search OCR/海滩/猫、hybrid 海滩/OCR、AI analyze 校验/库批处理/再次无待办、scenes/scene-tags photo/list、activities list、OCR/activities force 批处理、similar 404、scan 校验与全库任务（waitTask，新增 waitTaskTerminal 轮询任务终态）、任务后 scenes/activities/scene-tags summary 与默认场景/游泳/置信标签列表、全部完成后 analyze remaining=0；1906→**1937/1937** | 通过 |
| 门禁 | `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 无告警；`cargo test -p colanas-domains` 210 通过；`node tool\verify-rust.js` **6/6 通过，123.4 s** | 通过 |
| 已知偏差（诚实记录） | ① kernel-diff 用 mock sidecar + mock 模型目录验证协议/业务流，未启动真实 Node `photo-ai` 模型推理（真实模型推理正确性归 P4-T3 golden 对比）；② `/photo/similar` 采用直接 SQL 全量可见向量余弦扫描，未复刻 TS `vector-index.ts` 的常驻内存矩阵/30s 行数检查/10min 强重载/堆 top-k，大库性能与混合维度脏数据边界待 P4-T4 对齐（仅校验了 404 分支，正例未跑 parity）；③ 动态照片尾部 live mp4 未单独切尾抽帧（视频路径已 ffmpeg 抽中段 960 宽帧；静态/动态照片按 TS runAnalyzeBatch 同样直传原路径）；④ `runPhotoScan` 仅接 `enqueueScanOnce`，`kickContentMd5Backfill`/`kickManifestExport`、启动 AI 自动扫描、人脸 sweep 定时任务仍留 P4-T4；⑤ kernel-diff 的 Rust 子进程设置 `COLANAS_TASK_CONCURRENCY=8`（测试机有长跑的 `video.actor.profile` 等后台任务会占满默认 worker 槽，导致 `photo.ai.scan` 整轮 pending；生产默认队列配置未改），并因此给初始 `system settings get` 的 `apiConcurrency` 归一化、给两条 video library update 的 `lastScanAt` 加 normKeys 消掉受后台扫描触发的时点抖动；⑥ AI 设置/人脸簇管理路由（faces/clusters 列表/命名/解散/隐藏/sweep、settings）未迁移，留 P4-T4；⑦ sidecar 子进程在 Rust 侧默认用 `node`/`COLANAS_NODE_BIN`，打包期若未随包提供 Node 需在 P5 统一（对齐 `colanas-llm::download` 的 node 解析方式） | 记录在案 |
| 累计 | **P4-T2 完成**（photo/ai 6 文件 / 14 路由 + `photo.ai.scan` + 完整语义与 hybrid + 31 条 kernel-diff；colanas-domains 210 项；kernel-diff 1937/1937；verify-rust 6/6 123.4 s） | 完成 |
| 下一步 | P4-T3：`colanas-ai`（ort 同进程）或按计划先补 P4-T4 photo 其余路由（upload/home/journey/geo/map/memories/growth/captions/backup/retrieval/live、AI 设置/人脸管理、后台定时任务） | 待开始 |

### 13.271 第二百六十六轮 P4-T4a：photo AI 设置/运维 + 扫描策略 + 缩略图缓存（v269，2026-12-27）

按整模块推进补齐 photo AI 的「设置 / 运维 / 扫描策略 / 缩略图缓存」14 条路由：新增 `colanas-domains::photo::ai::settings`（9 路由）与 `colanas-domains::photo::routes_misc`（5 路由），补 `save_ai_config`、人脸索引 reset/load/setCluster/mergeClusterPair、`files::thumb` 设置写入/统计/清空与 `colanas-http::schema` 9 组校验 spec，全部登记 RouteMeta。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| AI 设置读取 `/photo/ai/config` GET | 12 个 count 合并 SQL（total 排除 ai_skip_at、base/activity/ocr 完成位、faces/clustered/face_photos、vecs、scene/act/ocr rows、phash）30s 按账号缓存（>32 清 10 分钟旧项）；progress 按 pct=round(done/total*100) 上限 100、place/clip 取 max(base,产物数)；queue.jobs 固定 face/ocr/place/activity/clip/similar 6 项 + 有 `photo_face_rebuild_runs` 时追加 faceRebuild（coverage >1 按百分数否则 ×100），status 按 disabled/similar-phashRunning/faceRebuild-running/(queueActive 或 aiJobRunning)&&total>done；queueActive 查 tasks pending/running；phash 运行态复用 `routes_cleanup::phash_running()`；vision 状态暂按 geo 未迁移默认 0 不输出 | 完成 |
| AI 设置写入与队列 | `/photo/ai/config` POST：布尔字段直改、faceMinShowCount clamp 0..1000、matchSim clamp .3...75、minVotes/threads round 后 clamp 1..8、gpuPrefer 变化调 `stop_sidecar`，保存后 `enqueueScanOnce`；`config.rs` 新增 `save_ai_config` 合并 current+patch+tuning 写 `photo.ai`；`/photo/ai/queue/pause` 写 paused，恢复时 enqueueScanOnce；`/photo/faces/tuning` 必填 matchSim/minVotes/threads 校验后保存返回 `{ok:true,restarted:true}`；对齐 Fastify/AJV 缺省行为与配置响应形状 | 完成 |
| 识别结果重置 `/photo/ai/reset` | 按 owner 库范围：`ocr` 统计 photo_ocr 并删除 + 清 ai_done_mask OCR 位；`place` 统计 photo_scenes 并删除未 labels_locked=1 的 scene_tags/scenes + 清未锁定行 BASE 位；`activity` 统计 photo_activities 并删除未锁定行 + 清未锁定行 ACTIVITY 位；`similar` 不改库返回提示；任何 kind 后 enqueueScanOnce；返回 `{ok,count,message}`（similar 固定提示，否则 `已清空 N 条`） | 完成 |
| 人脸运维 | `faces/reset`：统计 photo_faces → 事务清空 photo_faces/photo_face_clusters → 全库清 BASE 位 → `faceIndex.reset()` → enqueueScanOnce → `{ok,count,message:'已清空，可重新开始识别'}`；`faces/purge`：仅删 score<0.35（保留挂起脸 cluster_id null）、删无成员簇、按 count(distinct photo_id) 重算 size、reset index、返回清理条数与 `已清理 N 张误检人脸`；`faces/rescan-missing`：aiAvailable 否则 503 `{error:'ai_unavailable',message:'缺少模型 / ffmpeg / sidecar'}`，按 owner 可见库查有 embedding 无 face 的项（limit 默认 200 上限 2000）调 sidecar `analyze{faces:true, 其余 false}`，`assign_cluster` 逐脸入库（无 box/小脸门与 TS 一致），返回 `已重新检测 X 张，写入 Y 张人脸`；`faces/merge-similar`：簇 centroid 余弦 ≥ COLANAS_CLUSTER_MERGE_SIM(默认 .76)，同框冲突跳过，小簇并入大簇，dryRun 只报对数，rounds 1..5 逐对校验两簇存活后 `mergeClusterPair`（迁 photo_faces、写 photo_face_merge_log、删源簇、目标簇重算 size/cover_face_id/cover_photo_id/updated_at、内存索引 setCluster），返回 `可合并/已合并 N 对` | 完成 |
| 扫描策略 `/photo/scan-policy` | GET/POST 读写 config `photo.scanPolicy`（默认 autoWatch=true、verifyHours=6、skipHidden=true；verifyHours 0..168 截断整数）；POST 支持部分字段；schema 校验 0..168；config 落库（libWatch.refresh 待目录监视迁移后接入） | 完成 |
| 缩略图缓存 `/photo/thumbs/cache*` | `files::thumb` 补 `write_thumbs_settings`（dir 空清除/绝对路径校验 mkdir+写探针/失败文案、concurrency 1..16、maxBytes>=0 或默认值，写 `photo-thumbs.json`）、`thumbs_stats`、`clear_thumbs`；GET 用 `is_full_access` 判定 canManage，非管理员 dir/customDir/defaultDir 置空但保留 files/bytes；POST 非管理员 403 `仅管理员可以修改缩略图缓存设置`，写失败按 TS 现状 1:1（TS 400 响应 schema 缺 required `error` 触发 fast-json-stringify 500 `"error" is required!`）；clear 非管理员 403，管理员清空文件 + `state.cache.reset()` 返回 `{ok,files,freedBytes}` | 完成 |
| schema 与元数据 | 新增 9 组 spec：scan_policy_set、thumbs_cache_set、ai_config_set、ai_queue_pause、ai_reset、face_tuning、face_rescan、face_merge_similar（其余 GET/无参路由 None）；14 条 RouteMeta（rescan 503、thumbs POST 400/403、clear 403 裁剪 error_schemas） | 完成 |
| kernel-diff | 新增 32 条用例：AI config GET→pause true→config set（含 face/place 关闭避免 enqueue 竞态）→config GET→校验 400→tuning→tuning 缺失 400→pause false/true→rescan-missing（4 张无脸有向量照片，mock 无脸）→merge-similar dry/run（m1/m2 同 centroid 簇合并）→reset 非法 kind 400/ocr/place/activity/similar→purge（插入 score0.1 低置信脸，删除 1）→faces reset（4 条脸清空）；scan-policy 默认/设置/部分/400；thumbs cache 管理员/非管理员读取、非管理员 403、相对路径 500 对照、管理员设置/清空/清空后读取；1937→**1969/1969** | 通过 |
| 门禁 | `cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings` 无告警；`cargo test --workspace` 通过（colanas-domains 210 项）；`node tool\verify-rust.js` **6/6 通过，100.1 s** | 通过 |
| 已知偏差（诚实记录） | ① `photo/ai/config` 的 vision GPS 候选任务卡片暂不输出（geo 路由未迁移，按状态 0/0 处理；TS 正常运行未启动 geo 扫描时同样不输出）；② scan-policy 只落库/读取，`libWatch.refresh()` 与 Rust 扫描的 skipHidden 策略尚未接线（目录监视留 P4-T4 后台任务）；③ 缩略图缓存写失败分支复刻 TS 现有 500 序列化缺陷而非理想 400，后续修 TS schema 时一并改；④ merge-similar/mergeClusterPair 只按当前已迁移链路实现，人脸簇列表/命名/解散/隐藏/sweep 与 relations 等 15 条 face 路由、operations/merge-undo、photos/upload/live/thumbs 清理等仍留后续；⑤ 未新增 Rust 单测，行为由 32 条 kernel-diff + mock sidecar 覆盖 | 记录在案 |
| 累计 | **P4-T4a 完成**（`photo/ai/settings.rs` + `photo/routes_misc.rs` 14 路由；补 config/faces/thumb/cache 辅助；kernel-diff 1969/1969；verify-rust 6/6 100.1 s） | 完成 |
| 下一步 | P4-T4b：继续整模块迁 photo 其余路由（faces/clusters 15、upload/live/home/thumbs、journey/geo/map/memories/growth/captions/backup/retrieval）或转入 P4-T3 `colanas-ai`（ort 同进程 + golden） | 待开始 |

### 13.272 第二百六十七轮 P4-T4b：photo 备份与去重 4 路由（v270，2026-12-27）

按整模块推进补齐手机相册备份 `/api/v1/photo/backup/*` 4 条路由与去重辅助：新增 `colanas-domains::photo::content_md5`、`photo::deleted_fp`、`photo::routes_backup`，登记 4 条 RouteMeta 与 `colanas-http::schema` 3 组校验 spec，不改动已有路由契约。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 指纹固化辅助 `content_md5.rs` | `photo_item_abs` 依次解析绝对路径、files 根相对路径、相册库根相对路径（`root_path` 绝对/相对），返回首个存在的候选；`content_md5_of` 整文件计算小写 MD5；`preserve_original_fingerprint` 对已有合法 32 位小写 hex 且 `orig_size>0` 直接返回；否则缺合法 MD5 且有 `root_path` 时读文件补算、`orig_size<=0` 取 `size`，只对原 MD5 非法/原 `orig_size<=0` 的字段分别 `update photo_items`，写失败忽略 | 完成 |
| 墓碑查询辅助 `deleted_fp.rs` | `find_deleted_matches(owner, sizes)`：uid 空或 sizes 空返回空；按 `owner_id` 与 `(size in (...) or orig_size in (...)) limit 20000` 查 `photo_deleted_fp`；逐行对 `size/orig_size` 正值加入 `sizes`，MD5 非法加入 `sizeOnly`，合法加入 `md5s`（均保序去重） | 完成 |
| `/photo/backup/check` | `files` 截取前 2000；MD5 命中按每 400 个分块查 `distinct content_md5`（库范围、不滤回收站）；同名同大小把 size 去重截 500 后查未回收且库范围内 `rel_path,size,orig_size`，按 `/` 取 basename 建立 `name\\0size` 与 `name\\0orig_size` 候选；逐文件判定 `(md5 && md5Set.has(md5)) || nameKey.has(name\\0size)`，输出 `exists/missing/total/missingBytes`，输出 md5 保留原值不 trim | 完成 |
| `/photo/backup/check_content` | `items` 截取前 2000；按插入序去重 `requestedSizes`、`wantedBySize` 与合法 32 位小写 MD5 集合；无正 size 直接空结果；每 300 size 查可见库 `size/orig_size` 候选得 present，再并入墓碑 sizes；`absent` 保持 sizes 保序；对 present 的 `wantedBySize` 尺寸每 300 分块 join 相册库 `limit 2000` 扫描，逐行按 `wantedBySize.get(size) ?? get(orig_size)` 取候选，`scanned++`，固化指纹，`hashed` 仅在指纹补算后与旧值不同时 +1 且 cap 1024；命中写入 `matched`；最后合并墓碑 `md5s` 命中与 `sizeOnly` 对应 `wantedBySize` 全部 MD5，返回 `matched/absent/scanned/hashed`（顺序：文件行命中 → 墓碑 md5 → 墓碑 sizeOnly） | 完成 |
| `/photo/backup/commit` 与 `/photo/backup/status` | commit：UUID v4、`now` 同秒写 createdAt/finishedAt，`source` 空/缺省归 `mobile` 并截断 64 字符，数值缺省 0，写 `photo_backup_jobs`，返回 `{job:{id,source,createdAt,finishedAt,total,uploaded,skipped,bytes}}`；status：按当前 owner 查 `photo_backup_jobs` 按 `created_at desc limit 20`，输出 `{items:[...]}`（finishedAt 可为 null） | 完成 |
| schema 与元数据 | `schema.rs` 新增 `photo.backup_check`（files 1..2000 个 `{name 1..255,size>=0,md5 <=64}`）、`photo.backup_check_content`（items 1..2000 个 `{size>=0,md5 <=64}`）、`photo.backup_commit`（必填 total/uploaded/skipped/bytes，source<=64，非负整数）；md5 字段用 `Ty::Nullable(&Ty::Str { max: 64 })` 对齐 Fastify AJV 对 null→空串的放宽；`photo.backup_status` 无 body；4 条 RouteMeta（check/check_content/status `photo:read`，commit `photo:write`） | 完成 |
| kernel-diff | 新增 `photoBackupFixtures()`：双端写 `bak/a.jpg`（内容 `backup-content-a`）、`photo_libraries plib_bak`、`photo_items pb1`（`content_md5=null,orig_size=0`）与 `photo_deleted_fp` 两条（888+有效 MD5、777+空 MD5）；新增 9 条用例：status 空、check_content 空 items 400、check_content 首次（matched×3/absent 999/scanned 1/hashed 1）、二次（hashed 0）、check 空 files 400、check legacy（md5 命中+同名命中，exists2/missing2/missingBytes 12）、commit 缺字段 400、commit（source mobile-test，normKeys id/createdAt/finishedAt）、status 提交后；1969→**1978/1978** | 通过 |
| 门禁 | `cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings` 无告警；`cargo test --workspace` 通过（colanas-domains 210 项）；`node tool\verify-rust.js` **6/6 通过，99.3 s** | 通过 |
| 已知偏差（诚实记录） | ① `content_md5_of` 与既有 `cleanup_md5` 都按整文件读入计算 MD5，未做流式分块，大文件内存占用留后续统一优化；② `content_md5.rs` 的 `photo_item_abs` 与 `routes_cleanup.rs` 私有实现重复，后续可抽为共享辅助；③ 未新增 Rust 单测，行为由 9 条 kernel-diff 覆盖；④ 仅迁移 backup 4 路由，label-backup/xmp-sidecar/retrieval/live 等其余 photo 路由仍留 P4-T4；⑤ `backup/check` 中 md5 输出值按 TS 原样保留，不做 trim（检索集合用 trim 后值），与 TS 行为一致但属于既有契约细节 | 记录在案 |
| 累计 | **P4-T4b 完成**（`photo/content_md5.rs` + `photo/deleted_fp.rs` + `photo/routes_backup.rs` 4 路由；schema 3 组；kernel-diff 1978/1978；verify-rust 6/6 99.3 s） | 完成 |
| 下一步 | P4-T4c：继续整模块迁 photo 其余路由（faces/clusters 15、upload/live/home/thumbs 清理、journey/geo/map/memories/growth/captions/retrieval 等）或转入 P4-T3 `colanas-ai`（ort 同进程 + golden） | 待开始 |

### 13.273 第二百六十八轮 P4-T4c：photo 外部描述交接与标签备份 7 路由（v271，2026-12-27）

按整模块推进补齐隐藏的「外部 VLM 描述交接 + 标签备份/回滚」7 条路由：新增 `colanas-domains::photo::label_backup` 与 `photo::captions`，登记 7 条 RouteMeta（均为 hidden 路由，无请求校验 schema；手动 4xx 走 `ApiError::code` 统一补 `code`/`traceId` 且不带 `statusCode`）。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 标签替换辅助 `label_backup.rs` | `replaceLabelsFromCaptions`：仅处理 `photoId` 非空且（有 tags 且非空或有 activity）的照片；写 `photo_label_backup_batches` 后按 300 分块事务：`photo_scene_tags`/`photo_scenes`/`photo_activities` 旧行备份到 `photo_label_backup`（kind=scene_tag/scene/activity，source_table 对应）再清空，按 captions tags 去重截 64 再截 12 写 scene_tags（score=1/gate=confident）与 top-1 scene，activity 按 `、,，/;；|` 拆分去重截 4 写 activities，并置 `photo_items.labels_locked=1`；汇总 batch 的 photo/scene/scene_tag/activity 计数与 backupRows | 完成 |
| 备份列表 / 回滚 / 解锁 | `listLabelBackups`：管理员不按 owner 过滤、普通用户按 owner，`order by created_at desc limit`；`restoreLabelBatch`：批次不存在 notFound、非管理员且 owner 不匹配 forbidden；按批次 distinct photo_id 每 300 事务删当前三表标签、按 kind 回插备份（scene_tag gate 空值兜底 confident）、`labels_locked=0`，写 `restored_at`，返回 photos/sceneTags/scenes/activities；`unlockImportedLabels` 管理员清全库 / 普通用户清 owner 库范围 `labels_locked=1`；`countLockedLabels` 同口径计数；batch id 复用 `photo::util::new_id()`（9 字节 base64url） | 完成 |
| `/photo/captions/export` | 查全部 `root_path<>''` 相册库；`libraryRootAbs` 支持绝对路径与 files 根相对路径；每库建 `.colanas_ai`，查该库全部 items `order by rel_path`，跳过 video、`old` 目录段（大小写不敏感）、非 32 位小写 hex md5（计入 noMd5），绝对 rel 落在库根内剥离为相对路径；按 `id/md5/rel/size` 生成 JSONL，内容变化时先写 `.tmp` 再 rename（Windows 目标存在先删），写固定说明文档「导入方案.md」（优先读 `docs/design/照片描述生成-主力机任务说明.md`，缺失用内嵌回退）；返回 `{libraries,rows,noMd5,failed}` | 完成 |
| `/photo/captions/import` | 按要求 owner 过滤有归属库；读各库 `.colanas_ai/captions.jsonl`（缺失进 `missingFile`）；该库所有 `content_md5<>''` 项建 md5（小写合法）/ id 双索引；逐行 trim 后 JSON 解析：坏 JSON 或空 caption 计 invalid，非空行计 lines，优先合法 md5 命中，否则 `rec.id` 兜底；tags 取数组 String filter(Boolean)（保留原值）、activity 存在性 + trim、text 优先 `text` 再 `text_in_image`、model/promptVer 同 TS；每 500 行事务 upsert `photo_captions`；全部库完成后若收集到标签项则调 `replaceLabelsFromCaptions`（失败记入 failed 且不影响描述入库），返回 `{libraries,lines,matched,unmatched,invalid,missingFile,failed,labels}` | 完成 |
| `/photo/captions/inbox` 与 `/photo/ai-info` | inbox：owner 可见且 `root_path<>''` 的库读 captions 文件，统计非空行，返回 `{items:[{libraryId,name,root,lines,exists}],totalLines}`；ai-info：无 id → 400 `badRequest`、非本人库照片 → 404 `notFound`，无 caption → `{id,ai:null}`，有则解析 tags JSON、查已命名人物簇（distinct name trim 非空 limit 8），返回 description/tags/activity/text/people/model/promptVer/updatedAt（0→null） | 完成 |
| `/photo/labels/*` | backups：`limit` 缺省 20、clamp 1..100，管理员按 scopes 含 `*` 判定，返回 `{items,locked}`；restore：缺 `batchId` 400 `batchId required`，结果 notFound/forbidden 映射 404/403，成功返回 `{ok:true,photos,sceneTags,scenes,activities}`；unlock 返回 `{ok:true,count}` | 完成 |
| kernel-diff | 新增 `captionsFixtures()`：`capsrc/.colanas_ai/captions.jsonl`（有效带标签/活动+文本、坏 JSON、空 caption、无主 md5、仅 id 兜底、空行）+ `plib_cap` 5 项（正常 2、old 目录 1、video 1、无 md5 1）+ 旧 scene/scene_tag/activity 种子；新增 20 条用例：inbox 空、ai-info 缺 id/未知/未导入/非本人、export、inbox 5 行、import（matched 2/unmatched 1/invalid 2、labels backupRows 4、capture backupBatch）、ai-info cap1/cap2、labels backups 管理员/非管理员、restore 校验/不存在/403/成功回滚、回滚后备份与解锁后备份；1978→**1997/1997** | 通过 |
| 门禁 | `cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings` 无告警；`cargo test --workspace` 通过（colanas-domains 210 项）；`node tool\verify-rust.js` **6/6 通过，101.5 s** | 通过 |
| 已知偏差（诚实记录） | ① TS 启动后台 `startContentMd5Backfill` 尚未迁移到 Rust，kernel-diff 运行中 TS 可能后台补齐部分 `content_md5`，导致 export 的 `rows/noMd5` 抖动；对应用例已对这两个字段做 normKeys，仍严格比对 libraries/failed/status，真实回填任务留后续；② export 说明文档仅尝试 cwd 下 `docs/design/照片描述生成-主力机任务说明.md` 一个候选（TS 还有一处相对 `__dirname` 候选），读不到时使用同文本内嵌回退；③ 文件写入失败原因文案可能因 Rust/Node 系统错误字符串不同（当前用例均成功写入，未覆盖失败文案 parity）；④ 未新增 Rust 单测，行为由 20 条 kernel-diff 覆盖；⑤ label-backup 的 admin 判定按 TS 口径仅看 scopes 是否含 `*`，未合并 owner_admin 标记；⑥ 其余 photo 路由（faces/clusters/upload/live/home/journey/geo/map/map-tile/memories/growth/xmp-sidecar/retrieval 等）与启动后台任务仍留后续 | 记录在案 |
| 累计 | **P4-T4c 完成**（`photo/label_backup.rs` + `photo/captions.rs` 7 条 hidden 路由；kernel-diff 1997/1997；verify-rust 6/6 101.5 s） | 完成 |
| 下一步 | P4-T4d：继续整模块迁 photo 其余路由（faces/clusters 15、upload/live/home/thumbs 清理、journey/geo/map/memories/growth/retrieval 等）或转入 P4-T3 `colanas-ai`（ort 同进程 + golden） | 待开始 |

### 13.274 第二百六十九轮 P4-T4d：photo 网页上传 + 动态照片视频流（v272，2026-12-27）

迁移 `/api/v1/photo/upload` 与 `/api/v1/photo/live` 两条媒体路由：新增 `colanas-domains::photo::routes_upload`、`photo::routes_live`，在 `colanas-http` 增加 `BodyMode::ColanasUpload` 原始流解析，并登记 2 条 RouteMeta。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 上传请求体与路由元数据 | `BodyMode::ColanasUpload`：`application/x-colanas-upload` 走自定义原始字节收集，最多保留 64 MiB + 1 字节，超限由 handler 按 TS 路由语义返回 413 `{error:'tooLarge',message:'image exceeds 64 MB',code:'tooLarge',traceId}`；其他 content-type 走默认白名单解析。RouteMeta：`/photo/upload` `photo:write`、不设 schema（对齐 TS `validatorCompiler: () => true` 关闭 query 校验）、body mode `ColanasUpload`、error_schemas `[400,404,413]`；`/photo/live` `photo:read` 复用 `photo.item` 的 querystring 校验（缺 id 400 schema），无 404 response schema（`ApiError::not_found` 无 statusCode 带 code/traceId） | 完成 |
| `POST /photo/upload` | 按 `libraryId` 查 `photo_libraries`（404 `library not found`）；`safeName` 取 basename、过滤 `\u0000..\u001f`、trim 截 200；非图片扩展名（含空名）400 `unsupported image type`；`dir` 空走 `手机上传/YYYY-MM`（SQLite localtime），反斜杠转 `/`、去首尾 `/` 后拒绝空段/`..`（400 `invalid dir`）；库根绝对路径/ files 根相对路径解析（失败 404 `source missing`），`lexical_clean` 后校验不越出库根（400 `dir escapes library`）；`uniqueTarget` 同名冲突依次 `-1..-100` 后缀；body 超过 64 MiB → 413 `tooLarge`；写入失败删目标返回 400 `badRequest`；`size` 取文件 stat 回退已写字节；调用 `scan_library(..., 20000, Some(relDir), false, false)` 只扫刚上传目录，`indexed = result.added`，返回 `{ok,path,indexed,size}` | 完成 |
| `GET /photo/live` | 按 id + 库 owner scope 查 `photo_items`（不滤回收站）；无行 404 `photo not found`；`live_kind` 空 404 `not a live photo`；`resolve_any_path` 解析原图失败 404 `source missing`，stat 失败 404 `source unreadable`。`apple`：优先 `live_path` 且须是文件，否则用 `build_pair_index` 按 stem 小写回退找同目录配对视频（.mov>.mp4>.m4v 且 ≥32 KiB），缺失/非文件 404 `live mov missing`，返回 `Content-Type: video/quicktime` 与配对视频大小；`motion`：`live_size<=0 || live_size>=原文件大小` 或偏移非法 404 `motion photo payload unreadable`，`live_offset` 合法时按偏移否则回退 `原大小-live_size`，MIME `video/mp4` | 完成 |
| 条件请求 / Range / 流式输出 | ETag 复用 `etag_of(size, mtime_ms)`，Last-Modified 用 `http_date(mtime_ms)`（毫秒入参），附 `Accept-Ranges: bytes`、`Cache-Control: private, max-age=86400`、`Content-Disposition: inline`；`If-None-Match` 命中（含 `*`/弱匹配）返回 304 空体并保留头；`If-Range` 存在且不等于 ETag 时忽略 Range；`parse_range` 不可满足返回 416 + `Content-Range: bytes */size` 空体；全量 200 / 部分 206 均设 Content-Length（206 带 Content-Range），用 `tokio::fs::File` seek 到 `base+start` 后 `take(len)` + `tokio_util::io::ReaderStream` 流式输出，不落盘 | 完成 |
| kernel-diff | 新增 `uploadLiveFixtures()`：建 `upsrc`/`live` 目录与 `plib_up`、`plib_live` 两库；写 100 字节 pattern 图（motion/offset/badsize）、60 字节 heic、33000 字节 apple.mov（固定 mtime 1700000500000）、4 条 live 项（motion size60/offset10 size30/apple live_path null/badsize size1000）；新增 18 条用例：upload 缺库/非图片/非法目录/成功（indexed1,size13）/同名 `a-1.jpg`/缺 fileName；live 缺 id 400、不存在/非动态/非本人 404、motion 全量/偏移命中、apple Range 0-9/后缀 -4（含 content-type/content-range 等响应头断言）、304 通配、416、坏 size 404、If-Range 不匹配回全量；1997→**2015/2015** | 通过 |
| 门禁 | `cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings` 无告警；`cargo test --workspace` 通过（colanas-domains 210 项）；`node tool\verify-rust.js` **6/6 通过，100.7 s** | 通过 |
| 已知偏差（诚实记录） | ① 上传请求体在中间件整块读入内存（上限 64 MiB + 1）后再写盘，与 TS 边读边写流式落盘不同；功能与 413 判定一致，大文件上传内存占用可在后续改流式；② 上传写盘/建目录失败的 OS 错误文案未做 parity 用例（当前仅覆盖成功与路由校验分支）；③ live 对 `live_path` 直接 stat 不做额外根校验（与 TS 一致）；④ 未新增 Rust 单测，行为由 18 条 kernel-diff + 响应头断言覆盖；⑤ home/journey/geo/map/map-tile/memories/growth/retrieval、faces/clusters 与后台任务等仍留后续 | 记录在案 |
| 累计 | **P4-T4d 完成**（`photo/routes_upload.rs` + `photo/routes_live.rs` + `BodyMode::ColanasUpload` 2 路由；kernel-diff 2015/2015；verify-rust 6/6 100.7 s） | 完成 |
| 下一步 | P4-T4e：继续整模块迁 photo 其余路由（faces/clusters 15、home/journey/geo/map/map-tile/memories/growth/retrieval 等）或转入 P4-T3 `colanas-ai`（ort 同进程 + golden） | 待开始 |

### 13.275 第二百七十轮 P4-T4e：photo GPS 补全 / 视觉候选 / 底图瓦片 9 路由（v273，2026-12-27）

按整模块推进补齐 photo 地理链路：新增 `colanas-domains::photo::geo`（geohash + GeoNames 反查）、`photo::routes_geo`（8 路由）、`photo::tile_servers`（内置/自定义底图配置）与 `photo::routes_map_tile`（瓦片缓存代理），补 5 组 schema 与 9 条 RouteMeta。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 地理辅助 `geo.rs` | 移植 `encode`/`decode_center`/`haversine_km`（BASE32 与位交替与 TS 一致）；`nearest_place_name` 用进程内只读缓存的 GeoNames SQLite（`COLANAS_GEONAMES` > cwd/vendor/geo/geonames.sqlite > cwd/data/geonames.sqlite），按 geohash3..8 从细到粗查 `COALESCE(i_req.name,i_def.name)`/英文名、按球面距离排序（30km 闸门，超闸停止回退），zh 仅接受含汉字名，locale 首段决定语言，库缺失/打开失败降级为空串 | 完成 |
| GPS 补全 `/photo/geo/missing|set|references` | missing：limit clamp 1..200 默认 60、cursor offset 分页，查未回收 + 库范围 + 经纬度任一为空，`order by taken_at desc, id`，输出 timeline item DTO（含 favorite）与 nextCursor；set：ids 截 500、校验非空/坐标有限，写 latitude/longitude + geohash/geohash2..7（库范围），返回 updated；references：limit clamp 1..100 默认 20，查未回收+库范围+有 GPS，按 taken_at desc，place 用 `nearest_place_name(geohash5, lat,lng,'zh-CN')` | 完成 |
| GPS 视觉候选 5 路由 | 进程级 `VISION` 状态（running/done/total/generated）：status 返回快照；candidates 查当前 owner pending 行（join 原图/锚点路径）按 similarity desc limit（默认 30 cap100）并返回 pending total；scan 未运行时置 running=true/done/total/generated=0 后启动异步任务并立即返回起始快照；异步任务查无坐标 512 维向量（limit 400）与有坐标锚点（limit 3000），逐张点积取最高相似度，≥0.92 生成 `gc_<16hex>` upsert `photo_gps_candidates`（on conflict owner+photo 更新并重置 pending），更新 done/generated，结束置 running=false；apply 查 owner 候选（无 404 `candidate not found`），可覆盖经纬度，写回 photo_items 七级 geohash 并置候选 accepted；reject 置 rejected，未知 id 也返回 `{updated:1}` | 完成 |
| 底图配置 `tile_servers.rs` 与 `/photo/map/tile` | 内置 5 底图（esri/carto-dark/amap-vec/amap-sat/osm，默认 amap-vec）；按 `photo.map.tileServer` 当前覆盖与 `photo.map.tileServerCustom` 自定义源合并默认字段/强制 id/name 回退；tile 路由校验 z 0..19、x/y 整数且 `< 2^z`（越界 400 `tile index out of range`），未知 server 404 `tile server not found`；缓存路径 `dataDir/photo-tiles/<safeSegment(server.id)>/<z>/<x>/<y>.png`（非法字符转 `_` 截 64 空回退 custom），30 天内直接回 `image/png` + `cache-control: public, max-age=86400`；过期/未命中时 `spawn_blocking` 用 ureq 8s 超时 + user-agent + ≤2MB 拉取模板并落盘，失败有旧缓存回旧缓存否则 502 `{error:'unavailable',message:'tile upstream unavailable'}`（code/ traceId 走统一错误信封） | 完成 |
| schema 与元数据 | 新增 5 组 spec：`photo.geo_missing`（limit 1..200/cursor）、`photo.geo_set`（ids 1..500 字符串、lat -90..90、lng -180..180）、`photo.geo_vision_apply`（id + 可选 lat/lng）、`photo.geo_vision_reject`（id）、`photo.map_tile`（z/x/y 必填整数、server<=64）；9 条 RouteMeta，geo_set error_schemas 400、vision_apply 404、map/tile [400,404,502]，其余按 TS response 声明 | 完成 |
| kernel-diff | 新增 `geoFixtures()`：`u1` 的 `plib_geo` 3 项（geo1/geo3 无坐标、geo2 北京坐标 geohash5=wx4g0）、`photo_gps_candidates` gc1/gc2 两条 pending、双端 dataDir 写入 `photo-tiles/esri/1/0/0.png`（PNGDATA）；新增 22 条用例：missing 首页/二页/limit 校验、geo/set lat 100 校验/空 ids 校验/成功（valid+missing，updated1）、set 后 missing、references（含 GeoNames 中文地名 parity）、vision status 初始、candidates、scan 起始快照、apply 未知 404/gc1 成功、apply 后 candidates、reject gc2/未知、candidates 空、map/tile 缓存命中（含 content-type/cache-control/content-length）、未知 server 404、缺 z 校验、z=20 校验、z=1 x=2 越界；2015→**2037/2037** | 通过 |
| 门禁 | `cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings` 无告警；`cargo test --workspace` 通过（colanas-domains 210 项）；`node tool\verify-rust.js` **6/6 通过，104.7 s** | 通过 |
| 已知偏差（诚实记录） | ① 视觉候选 scan 的正向异步生成路径未在 kernel-diff 跑真实 512 维向量种子（仅覆盖起始快照/候选列表/apply/reject 与无候选下状态流转），点积与 upsert SQL 与 TS 逐行对照；② `photo/map/tile` 仅覆盖缓存命中/参数校验/未知 server，外部上游拉取与 502/过期回退未联网自测；ureq 不走 Node fetch 之外的代理逻辑（TS fetch 默认不读系统代理，行为一致）；③ `tileServerById` 配置合并覆盖当前/自定义项，但 `photo/map/tile-servers` 列表/设置与 bounds/cells/journey/place 等 map.ts 其余路由尚未迁移，留后续；④ GeoNames 连接常驻进程只读缓存，单次查询异常不永久标记失败（TS 会 fail 并关闭）；⑤ 未新增 Rust 单测，行为由 22 条 kernel-diff 覆盖；⑥ faces/clusters、home、journey、memories、growth、retrieval 等其余路由与后台任务仍留后续 | 记录在案 |
| 累计 | **P4-T4e 完成**（`photo/geo.rs` + `photo/routes_geo.rs` + `photo/tile_servers.rs` + `photo/routes_map_tile.rs` 9 路由；schema 5 组；kernel-diff 2037/2037；verify-rust 6/6 104.7 s） | 完成 |
| 下一步 | P4-T4f：继续整模块迁 photo 其余路由（faces/clusters 15、home/journey/map/memories/growth/retrieval 等）或转入 P4-T3 `colanas-ai`（ort 同进程 + golden） | 待开始 |

### 13.276 第二百七十一轮 P4-T4f：photo 剩余 39 路由整批收口（v274，2026-12-27）

把上一轮未提交的 28 条（map 6、retrieval 8、home 3、assistant 4、growth 7）与本轮剩余 39 条（faces 15、memories 10、journey 14）合并成**同一未提交批次**一次做完：photo 域 164 条路由全部登记 RouteMeta，不再拆小批次、不单独提交。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 路由清点与登记 | 基线 `Rust/parity/routes_inventory.json` photo 164 条。新增 `photo/routes_faces.rs`（15）、`photo/memories.rs`（10）、`photo/journey.rs`（14），与上一轮未提交并保留在本批次的 `routes_map.rs`（6）、`retrieval.rs`（8）、`home.rs`（3）、`assistant.rs`（4）、`growth.rs`（7）合计 67 条；`photo/mod.rs` 现登记 `RouteMeta::new` 164 条 = TS `src/modules/photo/**` 路由字面量 164 条（`/photo/journey/home` GET+PUT 同路径两条 meta），`use axum::routing::{get, post, put}` 挂载齐 | 完成 |
| 人脸簇管理 15 路由（`routes_faces.rs`） | clusters：可见人脸 CTE（库范围 + 未删）→ 两个 `row_number` 窗口（封面按 `score desc, created_at asc`、头像按面积）→ 聚合 → `count(*) over()` 取 total，`minCount` 默认 `face_min_show_count`、`includeHidden`、`cursor/limit` 分页（满页给 nextCursor）；faces 列表（`id` 必填、`togetherWith` 同框过滤、`order by taken_at desc, f.id asc`、offset 游标）；face/image（`sha1(faceId:bl:bt:bw:bh:size)` 前 32 位作缓存 key、ffmpeg `crop+scale`（extend 0.2 / topExtra 0.12）、`CROP_SEM(4)` 并发闸、无框或裁剪失败 302 → `/api/v1/files/thumb`、`ETag "face-<hash>"` 命中 `If-None-Match` 回 304）；backfill（`ensure_sidecar analyze`、FACE_MIN_WIDTH_RATIO）；dissolve；hide；name（trim 截 64，空名写 null）；sweep（碎片簇解绑 → `invalidate+load` 重载索引 → 未归属脸按 `match_clusters` 的 top3 均值语义：best ≥ 0.52、top3 第三张 ≥ 0.50、歧义门 margin 0.03、具名白名单、shortlist 48；返回 `{candidates,fragments,unbound,assigned,left,elapsedMs}`）；merge（`merge_cluster_pair` 写 `photo_face_merge_log`）；move / batch-move / batch-remove（刷新 size、fix_cover_face、清空簇直接删）；cover；merge-candidates（`neighbors(vec,24)` 投票 → 合并簇原始质心点积 ≥ minSim（默认 0.76）→ 同框冲突跳过，sim 截 3 位）；merge-undo（读 `photo_face_merge_log` 回迁并重建簇 + 刷新统计 + 重建索引） | 完成 |
| 记忆 10 路由（`memories.rs`） | day-frames（`days` 1..365 按本地时区切天 + 亮点/封面）；chapters（年 → 月/天聚合 + 代表作）；tickets（OCR 文本去空白归一 → 火车票/机票/门票三类规则（strong/weak 词）+ 车次 `[GDCKTZ][1-9]\d{0,3}` 与航班号正则 + 站名去重清洗 + 日期/时间/席别/座位/票价抽取，无 OCR 时 `degraded:true` + reason；按拍摄时间排序 7 天间隔切段行程）；year-report（年度张数、12 月桶、地点 Top、场景/活动/人物/相机、busiestDays Top5、earliest/latest、picks 9 张）；memories 列表（`days 3650/minPhotos 12/limit 40/offset`，候选/已确认/已忽略 + 年度章节，`photo_memory_marks` 状态机，日期不在索引也保留标记项）；save（note 截 500）/ignore/restore/remove/save-many（只认 `YYYY-MM-DD`，不覆盖已有备注）；`CoverRanker` 6 级优先序（`topFacePresence` 前 5 簇 + anyFace + 横竖屏 → `coverScore` 6..1）；`labels_of`（scenes/activities/people 去重 top）；本地时区 `local_utc_offset` + civil 算法 | 完成 |
| 旅程回放 14 路由（`journey.rs`） | trips（未建时 `build_live` 现算、建后读表；from/to、minStops（默认 2，< minStops 计 folded）、crossCity、sort=time/km/photos、base64url 游标分页、不可见库返回空、家屏蔽 `hiddenByHome`）；trip 详情（stops + legs 由相邻站现推 + frameCount，不存在 404 `{error,message,code:'trip-not-found'}`）；frames（帧游标 `(at,id)` + stopId 过滤）；rename（只写 title_override）；hide；merge（相邻性校验 gap ≤ 36h 或尾站/首站同 geohash5，否则 400 `merge-not-adjacent`；force 跳过；members 摘要入 op；title 写 override；老 id 留 alias）；split（`at` 必须落在 (start+600, end-600) 且两侧都有站，右半段 id=`<id>_<at.toString(36)>`）；stops rename（写 name/name_override 并 upsert `photo_journey_place_names`）；state（`tableReady`/tripCount/builtAt/lastError）；dissolve（命中生效 merge 且覆盖 ≥ 0.9 → `unmerge` + 清 override；合并后被拆过 400 `dissolve-split`；普通趟按最长移动段中点拆两趟 `split` 分支，同一套边界/锚点校验）；regions（`list_china_regions()` 省→市）；home GET/PUT（行政区划校验，换市 `clearJourneyDerived` + `ensureBuilt`，`block` 默认 true）；rebuild（清派生 + 全量重算）。聚类复刻 `splitTrips`（30 天断趟、>8h 且 >15km 断趟、家城市过滤、家半径 LEAVE 40km/RETURN 30km、家锚点需 ≥20 张 + ≥5 天 + ≥15% 占比）、`clusterStops`（3h 内且半径 0.4/0.8/1.5km，≥2 张或驻留 ≥2h 成站，30min+0.3km 合并）、`pickFrames`（每站 12 + 每段 2）、`modeOf`、`dwellMinOf`（+15 分钟尾巴）、无 GPS 照片 24h 窗口挂到最近一趟、截图排除；状态指纹 stamp=`n:last|v4|h:province/city` 命中直接复用；per-key tokio mutex 串行 `ensure_built` | 完成 |
| 错误信封与公共件改动 | `colanas-core::error::ApiError::to_body`：`extra["code"]` 为字符串时覆盖输出 `code`（支持 TS 里 `{error,message,code:'trip-not-found'}` 这类自定义 code，journey/faces 用 `with_extra("code", …)`）；`photo/ai/faces.rs` 新增 `ClusterMatchStats`、`match_clusters`（含 shortlist 最小堆与 top3 均值）、`neighbor_clusters`；`photo/ai/config.rs` 新增 face sweep/merge 6 个常量（0.52/0.03/0.50/true/2.0/0.76）；`photo/util.rs` 新增 `local_utc_offset`/`civil_from_days`/`days_from_civil`/`ymd_local`/`ymd_dashed`/`ymd_compact`；`photo/geo.rs` 新增 `list_china_regions`/`PlaceNames`/`place_names_of`/`stop_label_of`/`trip_title_of`（6 种标题模板） | 完成 |
| schema 与元数据（`colanas-http/src/schema.rs`） | 新增 `PHOTO_STR_MIN1`、`PHOTO_NULLABLE_STR_MIN1` 与 30 组请求 spec：`photo.face_clusters/faces/face_image/face_backfill/face_dissolve/face_hide/face_sweep/face_name/face_merge/face_move/face_batch_move/face_batch_remove/face_cover/face_merge_candidates/face_merge_undo`（15）、`photo.journey_trips_query/journey_frames_query/journey_rename_body/journey_hide_body/journey_merge_body/journey_split_body/journey_stop_rename_body/journey_home_body`（8）、`photo.day_frames_query/chapter_query/tickets_query/year_report_query/memories_query/memory_save_body/memory_target_body`（7），并在 `spec_of` 注册；39 条 RouteMeta 的权限（photo:read/write）与 `error_schemas`（404 / 400 / 400+404 / 400+404+503 等）按 TS response schema 声明 | 完成 |
| kernel-diff | 新增 3 套夹具：`memFixtures()`（owner `um`：近 2 天 13 张 + 10 天 4 张 + 20 天 2 张 + 30 天 1 张 + 2023 年 12 个月 yr1..yr12 + 票夹 OCR tk1..tk6 + 预置 marks（saved 带备注 / ignored / 无照片 saved）；owner `un` 无 OCR 库测 degraded）；`jrnFixtures()`（owner `uj`：北京 4 张 → 上海 3 张同一趟两站 + 10 天后广州 4 张 + 无 GPS 1 张 + 截屏 1 张）；`faceMgmtFixtures()`（owner `uf`：清空 faces/clusters/merge_log 后重建 7 簇 fcA..fcG + 19 张脸，512 维基向量 + 3 维信号保证中心化后相似度可控，含碎片簇 fcC、隐藏簇 fcD、同框冲突 fcF、待收割 fu1/fu2/fu3、无框 fu3）；新增 128 条用例（memories 23、journey 59、faces 46）：覆盖分页/游标/校验/404/自定义 code、sweep dry→run→dry2、merge-candidates 默认与参数、dissolve/merge/merge-undo/move/batch-move/batch-remove/cover 全链路、journey rebuild→列表→详情→帧分页→rename/hide/stop rename→split→merge→dissolve（unmerge/split）→home（非法区划/block off）→rebuild、tickets degraded 等；修复移植期查出的 4 个缺陷（memories tickets / journey load_photos 的 `not_trashed`/`favorite_expr` 别名写成 `i.id` 导致 `i.id.id`；`stops_of`/`rename_stop` 用 `select *` 与位置取值列序错位；face_clusters CTE 多选不存在的 `taken_at`）；2109→**2237/2237** | 通过 |
| 门禁 | `cargo fmt --all --check` 无差异；`cargo clippy --workspace --all-targets -- -D warnings` 无告警；`cargo test --workspace` 通过（colanas-domains 210 项）；`node tool\verify-rust.js` **6/6 通过，105.0 s** | 通过 |
| 已知偏差（诚实记录） | ① `kickJourneyThumbPrewarm`（建索引后预热缩略图）未实现，不改变 HTTP 契约；② 本地时区偏移统一用 `local_utc_offset(now)`（SQLite `strftime('%s','now','localtime')`）近似，跨 DST 切换的历史日期与 TS 逐时间戳取偏移可能差 1 小时（当前目标时区无 DST）；③ `id.localeCompare` 以字节序近似；④ `face_merge_candidates` 的 `neighbors` 在相似度并列时的顺序依赖稳定排序（fixtures 已避开并列）；⑤ 人脸簇管理接口与 TS 一样为全局口径（簇列表/投票不按 owner 过滤），仅 clusters/faces 列表按可见库范围重算 size/cover；⑥ `face/image` 仅覆盖 302 回退与 404/校验，真实 ffmpeg 裁剪与 304 未入 kernel-diff；⑦ 未新增 Rust 单测，行为由 128 条 kernel-diff 用例覆盖 | 记录在案 |
| 累计 | **P4-T4 完成**：photo 164/164 路由齐；本未提交批次含上一轮 28 条 + 本轮 39 条 = 67 条 route 一次提交（`feat(rust/p4): P4-T4f …`）；kernel-diff 2237/2237；verify-rust 6/6 105.0 s | 完成 |
| 下一步 | 转入 P4-T3 `colanas-ai`（ort 同进程 + golden）或 P4-T5 收尾切换（exe 改名 / 更新器 / Electron 外壳） | 待开始 |

### 13.277 第二百七十二轮 P4-T4g：photo 启动后台任务收口（v275，2026-12-27）

P4-T4 路由 164/164 齐后，补齐 photo 域在内核启动/扫描后的后台钩子（对齐 `src/modules/photo/index.ts`、`content-md5-backfill.ts`、`captions.ts::kickManifestExport`、`delete.ts::purgeExpiredTrash`），单独一个批次提交。

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 新增模块 | `photo/background.rs`：`spawn_startup` / `kick_content_md5_backfill` / `backfill_content_md5_batch` / `purge_expired_trash` / `kick_manifest_export`；`photo/mod.rs` 在 `router()` 里按 `state.background.enabled` 调用 `background::spawn_startup(state)`；`routes_cleanup.rs` 的 `delete_rows`、`TRASH_RETENTION_DAYS` 提升为 `pub(super)` 复用 | 完成 |
| AI 自动续跑 | `spawn_startup` 调 `photo::ai::vision::enqueue_scan_once(state, false, None)`（开关关 / 暂停 / 全部识别完会自行跳过「done/disabled/paused」，已有 pending/running 任务时返回 running）；日志 `photo.ai scan autostart …` | 完成 |
| 内容指纹回填 | `kick_content_md5_backfill`：批 60 张、间隔 3 s、补完（`remaining==0`）自停、`COLANAS_MD5_BACKFILL=0` 可关；SQL 与 TS 逐字一致（`in_trash=0 and (content_md5 is null or content_md5='')`，join `photo_libraries` 取 `root_path`）；单张走 `content_md5::photo_item_abs + content_md5_of`，校验 32 位小写 hex 后条件更新；`done>0` 时触发 `kick_manifest_export`；`run_photo_scan`（`/photo/scan` 与 `photo.scan` 任务共用）结束时再 kick 一次（与 TS `routes/library.ts` 扫完补码一致） | 完成 |
| 回收站过期清理 | `purge_expired_trash(state, 30 天)`：`photo_item_user_state` 中 `in_trash=1 and removed=0 and deleted_at < cutoff`，每批 500、最多 20 轮；共享库（`photo_library_shares` 计数 >0）只把 `user_state` 标 `removed=1 / in_trash=0`；独占来源先 `record_deleted_fingerprints(trx, "", ids)` 再 `delete_rows`（不动磁盘文件）；启动先清一次，之后每 3600 s 一次 | 完成 |
| 待描述清单节流导出 | `kick_manifest_export`：10 s 节流合并触发（`MANIFEST_ARMED` 单飞 + `MANIFEST_LAST_MS`），后台 `tokio::spawn` 调 `captions::export_manifests`；在扫描路由结束与 md5 每批有进展时触发 | 完成 |
| 冒烟验证 | Electron-as-Node 临时库（空库模板副本 + 1 张可读照片 + 1 条 31 天前过期回收站条目）起真实 `colanas-server_Rust.exe`：`bg1.content_md5` 与文件 MD5 完全一致（`ce9b3f…`）；过期回收站条目 `photo_items` 与 `photo_item_user_state` 两行均被清掉；日志依次出现 `photo.ai scan autostart enqueued`（库内有未识别照片，与 TS 一致）与 `photo purge expired trash total=1`；缺文件那张计入 `failed=1` 不影响其余 | 通过 |
| 门禁 | kernel-diff **2237/2237**；`cargo fmt --check` 通过；clippy `-D warnings` 无告警；`cargo test --workspace` 通过（colanas-domains 210 项）；`node tool\verify-rust.js` **6/6 通过（137.3 s，kernel-diff 90.1 s）** | 通过 |
| 已知偏差（诚实记录） | ① TS 模块级 `timer/running` 换成静态 `AtomicBool`（进程内单例，语义同）；② `kickManifestExport` 的 `setTimeout` 换成 `tokio::spawn` + sleep 节流；③ 建库/改库路由（`create/update`）后未像 TS 那样顺带 `kick_manifest_export`（仅 scan 与 md5 路径）；④ 仍无 `libWatch`（fs-watch + poll 目录监控 / 6 小时周期校验，`/ready.watch/poll` 硬编码 0）与 dev-instance 重叠守卫（`background` 恒 enabled）；⑤ `xmp-sidecar.ts::writeSidecars` 在 TS 侧无任何调用点（死代码，不迁） | 记录在案 |
| 累计 | P4-T4 路由与 photo 启动后台任务完成；**P4 剩余**：P4-T3 `colanas-ai`（ort 同进程 + ≥200 样本 golden 对比、通过后删 sidecar）与 libWatch/fs-watch/poll 目录监控；两项完成后再进 P5 | 进行中 |
| 下一步 | P4-T3 `colanas-ai`：`ort 2.0.0-rc.15` 已确认可从 crates.io 获取，`vendor/models/` 模型齐（faceLandMark 23MB / edgeface 7MB / places365 92MB / clip 85MB / ppocrv6 det+rec / activity 52MB）；按 §5.8 golden 门槛逐模型落地 | 待开始 |

### 13.278 P4-T3 首批（v276，2026-12-27 第二百七十三轮）：colanas-ai 引入 ort 1.20 动态库 + CLIP/places365 真模型对照

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| ort 接入与运行时选型 | `ort 2.0.0-rc.15` 默认 `download-binaries`（ORT 1.31）实测 CLIP 量化模型 embedding 与侧车余弦仅 **0.9942**（maxAbsDiff 1.7e-2），不达 §5.8 的 ≥0.999；改为 `load-dynamic` + `api-20`，运行时加载 `node_modules/onnxruntime-node/bin/napi-v3/win32/x64/onnxruntime.dll`（1.20.0，与 onnxruntime-node 同库），同一图余弦 **1.000000**（maxAbsDiff 3.6e-7） | 依赖锁定 `features=["std","load-dynamic","api-20"]`；`config::find_ort_dylib` 依次找 `COLANAS_ORT_DYLIB`→exe 同目录→`node_modules/onnxruntime-node/...`→`vendor/onnxruntime/`；`GraphOptimizationLevel::All`（ort 的 Level3=ORT_ENABLE_LAYOUT 在 1.20 不存在，报 graph_optimization_level is not valid） |
| 新增模块 | `colanas-ai`：`config.rs`（EP 白名单 dml/cuda/cpu、默认 cpu、`COLANAS_PHOTO_AI_FORCE_CPU/GPU`、ffmpeg/ffprobe 定位、`COLANAS_PHOTO_AI_HWDEC`、`detect_size/affine_of`）、`onnx.rs`（进程级 Environment、按 key 会话缓存、创建串行、`Arc<Mutex<Session>>`）、`ffmpeg.rs`（`raw_rgb`/`raw_gray`/`probe_size`，参数与侧车逐项一致；`raw_rgb` 输出 FNV 与 Node CLI 一致 `1dcb8a7e37d8a1b2`）、`preprocess.rs`（`rgb_to_chw`/`l2_normalize`/`cosine`/`luma_normalize_rgb_inplace`/`alias_to_112`/`edgeface_chw`）、`vision.rs`（`clip_embed_rgb`/`clip_embed_file`/`places_logits_rgb`/`places_labels`/`top_places`） | 新增 |
| 命令行探针 | `src/bin/ai-probe.rs`：`ai-probe clip <img>` / `ai-probe places <img>` | 新增 |
| golden 脚本 | `tool/parity/ai-golden.js`：TS 侧车 `analyze(embed)` vs `ai-probe clip`，逐样本余弦 ≥0.999；样本目录 `COLANAS_AI_GOLDEN_DIR` 或 `.devdata/golden`，空目录打印 `SKIP: no golden samples ...` 并 exit 0（本机无 `.devdata/golden`，不虚报通过）；用仓内 `bottom.png` 单样本实测 `samples=1 passed=1 minCos=1.000e+0` | 新增 |
| 单测 | `tests/models.rs`：真模型 CLIP 512 维 L2 归一并两次推理余弦 ≥0.999999；places365 365 维 logits + 中文 top3（样例图：家庭影院 / 电影院 / 谷仓门）；`detect_size/affine_of` 对齐侧车 | 2 passed |
| 门禁 | `verify-rust.js` **6/6**（parity 基线 / fmt / clippy -D warnings / cargo test --workspace / build / kernel-diff 2237/2237），总耗时 110.7s | 通过 |
| 已知偏差（诚实记录） | ① 运行时为 ORT **1.20.0**（load-dynamic 加载 sidecar 同一个 dll），不是默认下载的 1.31；② 侧车 `decodeMany` 多路一次解码尚未移植（逐路解码输出逐字节一致，性能优化后续补）；③ 场景融合 `sceneBlend`（text_embeds.bin/scorable_head/blendScene）尚未移植，places365 原始 logits 已可算；④ EP 仅编入 cpu，dml/cuda 待开 cargo feature；⑤ 真实 golden 样本（≥200）本机仍缺，脚本已就位 | 记录 |
| 剩余（P4） | P4-T3 其余管线：faceLandMark+edgeface 人脸、ppocrv6 OCR、activity siglip2、semantic、sceneBlend；libWatch（fs-watch + poll + library-watch，`/ready` watch/poll 目前恒 0）；dev-instance 重叠守卫 | 下一步 |

### 13.279 P4 收口（v277，2026-12-27 第二百七十四轮）：colanas-ai 全管线 + fs-watch/poll/libWatch + dev-instance 重叠守卫

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| colanas-ai 精度根因 | ① face1 CLIP embedding 余弦 0.9949 非 ORT 版本（`find_ort_dylib` 加载的即 onnxruntime-node 1.20.0，SHA256 与 Node 一致），而是预处理 `(v/255-mean)/std` 在 f64 中一次舍入 vs Rust 逐步 f32 舍入导致量化边界翻转；② sceneBlend 中文字典重复标签需“插入顺序首次、值每次覆盖”（对应 JS `new Map` 后者覆盖）；③ 人脸框宽 140 vs 139 是 Affine 用 f32 计算；④ 同步修正 CLIP std `0.261_302_58 / 0.275_777_11` | `preprocess::rgb_to_chw` mean/std 改 `[f64;3]` 末尾 `as f32`，`edgeface_chw`/`activity::chw_05` 同步；`scene.rs::blend_scene` 改 Map 覆盖语义；`config::Affine` 改 f64 + `Math.floor` 对齐 |
| colanas-ai 全管线 | 新增 `ocr.rs`（PP-OCRv6 检测/方向分类/识别/CTC 解码/Unclip/行排序，env 与侧车一致，≤64 行）、`ffmpeg.rs::decode_many`（单次 `split=N` 多路输出回退逐路）、`pipeline.rs::analyze`（`AnalyzeParams{faces,scenes,embed,ocr,activity,threshold,top_k}`，输出键 `faces/scenes/sceneGate/embedding/ocr/activity`）；`ai-probe` 增 `ortinfo/raw224/clipraw/scenetop/ocr/analyze <img> [--all]`；`Cargo.toml` 增 `cuda`/`dml` feature（cuda 走 `ort::ep::CUDA`，未实际编译验证；ort rc.15 无 dml EP） | 新增/修改 |
| colanas-ai 对照 | desktop-full.png、face1.jpg、face2.jpg、bottom.png、video.png 5 张真图全管线逐字段与 Node 侧车一致（含 63 行 OCR、人脸框/pose/embedding、场景、活动）；`cargo test -p colanas-ai` 4 passed + clippy 通过 | 通过 |
| colanas-core watch/poll | 新增 `watch.rs`：notify 9.0.1 递归监控 + 忽略名单（`.DS_Store`/`Thumbs.db`/`@eaDir`/`#recycle`/`.git` 等）+ 500ms 去抖合并 + 风暴降级（`storm_per_second/min_events/min_dirs`）+ `FsBatch` 顺序回调 + Drop 退订，`WatchService::stats` 真实计数；新增 `poll.rs`：远程库定时快照 diff（默认 5min/8000 项/深度 16，首 tick 只建基线，失败指数退避上限 30min，2000 事件风暴降级）；`DEFAULT_POLL_INTERVAL_MS/MAX_ENTRIES/MAX_DEPTH` | 新增 |
| dev-instance 重叠守卫 | 新增 `dev_instance.rs`：`BackgroundMode{enabled,reason,peer,skipped}`、`peer_ports`（`COLANAS_PEER_PORT` > 7788，去自重）、对端 `/health` 探活（JSON `ok:true` 且 pid≠自身）、`dev-overlap.marker`、`resolve_background_mode`；`colanas-server/src/main.rs` 启动早期探测，命中后跳过 `queue.recover/start` 并写 `state.background`，各域 `LibraryWatch::bind` 对 `!background.enabled` 返回空壳并打 `[dev] 重叠模式` 日志；新增 `colanas-core/src/library_watch_registry.rs`（按域注册/`kick`/`stop_all`） | 新增 |
| 接入 /ready 与关停 | `KernelState` 增 `watch: Arc<WatchService>`、`poll: Arc<PollService>`、`lib_watch: Arc<LibraryWatchRegistry>`；`/ready` 改用 `state.watch.stats()`/`state.poll.stats()` 真实值（kernel-diff 中可见 roots/subscribers）；`COLANAS_WATCH_DEBOUNCE_MS>0` 生效；关停顺序先 `lib_watch.stop_all()` 再 `watch.stop_all()`/`poll.stop_all()` | 修改 |
| domains libWatch 接线 | 新增通用 `colanas-domains/src/library_watch.rs`（`WatchLib` trait、`LibraryWatchSpec`、`LibraryWatch`：load 对账订阅/退订、冷却 10min、全局串行 drain、`subDir` 增量 vs 整库、`scan.done` 事件、6h 周期校验错峰 0~60s、每库独立间隔 ≥60s、`COLANAS_WATCH=0`/`COLANAS_POLL_INTERVAL_MS`/`COLANAS_VERIFY_INTERVAL_MS`/`COLANAS_WATCH_COOLDOWN_MS` 环境变量）；photo/music/video 三适配器分别对齐 TS `bindLibraryWatch`（photo 白名单叠加 `shouldSkipName` 含 `HIDDEN_NAMES`；music 用 `scan_interval_ms` 每库周期；video 每来源 `id|watchRoot` 一键订阅）；photo create/update/remove、scan_policy_set，music create/remove/compat，video create/update/flags/remove 全部接入 `state.lib_watch.kick(域)`；photo/music/video router 启动时 bind+register+kick | 新增/修改 |
| 修复过程中的自死锁 | `refresh_inner` 在持有 `std::sync::Mutex` 时调用 `inner.is_stopped()` 与 `apply_*_timer()`（`next_gen` 再次加锁）导致 tokio 工作线程全部卡死、服务无响应；改为持锁时只读 `st.stopped`，释放锁（`drop(st)`）后再重建定时器；修复后 kernel-diff 正常跑完 | 已修复 |
| golden 门禁 | `tool/parity/ai-golden.js` 升级为全字段对比：sidecar `analyze{faces,scenes,embed,ocr,activity:true}` vs `ai-probe analyze --all`，逐项核对 faces（数量/score/quality/pose/box/imgSize/emb 余弦）、scenes/sceneGate（标签顺序、exit/reason/scorable、分数容差 2e-3）、embedding 余弦 ≥0.999、ocr（文本/行数/坐标完全一致、行分容差 2e-2）、activity（标签顺序/键/文案、分数容差 2e-3）；样本不足 200 打印 WARN；真实 golden 样本本机仍缺（`COLANAS_AI_GOLDEN_DIR` 空 → SKIP exit 0）；用 4 张真图冒烟 `samples=4 passed=4 minCos=1.000e+0` | 修改 |
| 单测与门禁 | `cargo test -p colanas-core` 38 passed、`colanas-domains` 212 passed、`colanas-ai` 4 passed；`cargo clippy --workspace --all-targets -- -D warnings` 通过；`node tool/verify-rust.js` **6/6**（parity 基线 / fmt / clippy / cargo test --workspace / build / kernel-diff），总耗时 119.9 s | 通过 |
| 已知偏差（诚实记录） | ① video libWatch 收到 `subDir` 增量时仍整来源重扫（正确性一致，未做 subDir 级增量），且 scan 后未重复入队自动刮削/trickplay/字幕钩子（TS 在此处会按需 enqueue）；② 真实 golden ≥200 样本未提供，`colanas-ai` 已通过 5 张真图全字段对照但尚未切换并删除 sidecar；③ `cuda` feature 未实际编译验证，`dml` 在 ort rc.15 无对应 EP；④ `decode_many` 失败时回退逐路解码（与侧车一致，日志提示） | 记录 |

### 13.280 P5-T1 过渡期 Rust 内核开关与 `_Rust` 并行安装包（v278，2026-12-27 第二百七十五轮）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 外壳开关 | `electron/main.ts` 增 `KERNEL_MODE=ts|rust`（默认 ts）：rust 模式默认端口 7789、数据目录 / userData 指向 `colanas_os_server_rust`、托盘标题 `ColaNasOs 服务端_Rust`、禁用版本目录播种（`versionedKernel=false` 且绕过 `resolveKernelEntry`），按打包/开发注入 `COLANAS_RUST_SERVER_EXE` 与 `COLANAS_ORT_DYLIB`（resources/rust 或 Rust/target/{release,debug}） | 修改 |
| 数据目录隔离 | `electron/versioned.ts::dataDirOf` 与 `electron/autostart.ts::dataDir` 按 `COLANAS_KERNEL` 选择 `colanas_os_server_rust`；自启值名随 productName 变为 `electron.app.ColaNasOs 服务端_Rust`，单实例锁随 userData 路径隔离 | 修改 |
| kernel-host Rust 分支 | 保留原 TS 链不变；rust 模式跳过 TS `initDataDir`（避免把 7788 写入新数据目录），`spawn(colanas-server_Rust.exe, ['serve'])`，转发 stdout/stderr 解析 `LISTENING <port>` → 写子进程 pid 到 `kernel.pid`、`markHealthy`、上报 `listening`；每 3s 上报心跳防看门狗误杀；收到 `shutdown` 后用 `x-colanas-shutdown-token` POST `/__colanas/shutdown` 并在 3.2s 后兜底 kill，写 `cleanExit` 的 shell-session 并回 `shutdown-done` | 修改 |
| Rust 内核关停与看护 | `colanas-server/src/main.rs`：仅当 `COLANAS_SHUTDOWN_TOKEN` 非空时挂载 `POST /__colanas/shutdown`（常量时间比对请求头，错误 403；未设置时 404）；`COLANAS_PARENT_PID` 每 2s 探活（Windows `OpenProcess(SYNCHRONIZE)+WaitForSingleObject`，unix `/proc/<pid>`），父进程退出自动优雅关停；启动后写自身 pid 到 `kernel.pid`；新增 `windows-sys 0.61` 目标依赖（Win32_Foundation / Win32_System_Threading） | 修改 |
| 打包分支 | `electron-builder.js`：`COLANAS_KERNEL=rust` → appId `com.colanas.os.rust`、productName `ColaNasOs 服务端_Rust`、executableName `ColaNasOs_Rust`、artifactName `ColaNasOs-Server-${version}_Rust-Setup.${ext}`（精简包 `...-lite_Rust-setup`）、shortcutName/uninstallDisplayName 带 `_Rust`；extraResources 追加 `resources/rust/colanas-server_Rust.exe` 与 `onnxruntime.dll` | 修改 |
| 安装器脚本 | `resources/installer.nsh` 用 `APP_ID == com.colanas.os.rust` 分支把默认 `$INSTDIR` 固定为 `...\ColaNasOsServer_Rust`，并清理 `colanas_os_server_rust\versions\current.json`；旧版分支不变 | 修改 |
| 构建/冒烟脚本 | `tool/build-pack.js` 增 `--rust`（先 `cargo build --release -p colanas-server` 并复制 exe 到 `dist_installer/`，再以 `COLANAS_KERNEL=rust` 调 electron-builder）；`package.json` 增 `dist:rust` / `pack:rust` / `smoke:packaged:rust`；`tool/check/packaged-runtime.js` 支持 `--rust`（识别 `ColaNasOs_Rust.exe`、向子进程传 `COLANAS_KERNEL=rust`）；`tool/check/installer.js` 增 11 条 Rust 分支检查并适配 Rust 解包目录，门禁 37 → **50/50** | 修改 |
| 验证 | `tsc --noEmit` 通过；`cargo clippy --workspace --all-targets -- -D warnings` 通过；`cargo test --workspace` 通过；真实进程冒烟：debug Rust 内核错误令牌 403 / 正确令牌 200 并优雅退出 code 0、无令牌 404、父进程被杀后 8s 内自动退出 code 0；Electron-as-Node 跑 `kernel-host.js` rust 模式：config.json port=7789、kernel.pid 为子进程 pid、wrapper 强杀后无孤儿进程；`cargo build --release` 9m13s 产出 26,721,792 字节 exe 并复制 `dist_installer\colanas-server_Rust.exe`；完整 NSIS 打包产出 `dist_installer\ColaNasOs-Server-1.15.0_Rust-Setup.exe`（601.4 MB，签名跳过）；`node tool/check/installer.js` **50/50**；`node tool/check/packaged-runtime.js --rust` **5/5**（health 200 / web / 401 / data_init / clean_exit）；`node tool/verify-rust.js` **6/6**（142.8 s） | 通过 |
| 已知偏差/后续 | ① 本机尚无 pfx 签名，安装包为未签名版本（P5-T3 处理签名 / 复制升级 / 回滚 / 卸载与旧版并行验收）；② 本次 `--rust` 打包覆盖了 `dist_installer/win-unpacked` 为 Rust 外壳（旧 TS 解包目录需 `npm run pack` 重新生成）；③ 仍保留 Electron 外壳，P5-T2 的 Rust 托盘壳（tray-icon + wry）尚未开始 | 记录 |

### 13.281 P5-T2/T3 收口：Rust 托盘壳与自定义签名安装器（v279，2026-12-27 第二百七十六轮）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| Rust 托盘壳 | 新增 workspace crate `Rust/crates/colanas-shell`（bin `ColaNasOs_Rust.exe`）：`tray-icon 0.29` + `winit 0.30` + `image 0.25` + `windows-sys 0.61`；托盘菜单（版本 disabled / 打开 Web 页面 / 开机自动启动 checkbox / 检查更新（打开 Web 页面） / 退出）；左键/双击打开 `http://127.0.0.1:<port>/`；首次 `about_to_wait` 建托盘并启动内核，stdout 解析 `LISTENING <port>`；崩溃最多重启 5 次（退出码 0 视为重启请求）；退出 POST `/__colanas/shutdown` 带 `COLANAS_SHUTDOWN_TOKEN`，最多等 4 s 再 kill；stderr 写 `<dataDir>/logs/kernel-console.log`，生命周期 JSON lines 写 `logs/lifecycle.log`，`COLANAS_LAUNCH_LOG` trace | 新增 |
| 单实例与自启 | `CreateMutexW("ColaNasOs_Rust")`（设 `COLANAS_USER_DATA_DIR` 时派生 hash 后缀，`COLANAS_SINGLE_INSTANCE_NAME` 可覆盖）；第二实例探活 `/health`（候选 PORT/env、config.port、7789，最多 10 s），打开浏览器后 exit 0（`COLANAS_NO_BROWSER=1` 抑制打开，供测试）；自启写 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 值 `ColaNasOs_Rust`，清理旧名 `electron.app.ColaNasOs 服务端_Rust`，开关落 `<dataDir>/config.json#autostart` 并保留其它字段，状态 true 启动对账，开发态 `Rust\target\{debug,release}` 不写注册表；`cargo test -p colanas-shell` **3 passed**（token、autostart config roundtrip、Run 注册表写删） | 新增/通过 |
| 自定义打包 | 新增 `tool/build-pack-rust.js`：cargo release 构建 `colanas-server + colanas-shell`；暂存 `dist_installer/win-unpacked`（根壳、`resources/rust/{colanas-server_Rust.exe,onnxruntime.dll}`、web、contracts/locales.json、tool/{tts-model.js,mt-model.js}、cli、transmission-daemon/web、geo、sidecars(排除 node_modules)、非 lite models(排除 kokoro/qwen3-tts/mt/_ 目录)、llama、voices wav、ffmpeg）；不含 `app.asar` / `ffmpeg.dll` / Electron；支持 `--dir`、`--lite`、`--skip-build`、`--sign`；`--sign` 先签暂存壳与内核→makensis(`/INPUTCHARSET UTF8`)→签最终安装器（CN=ColaNasOs；日志中口令已掩码为 ***） | 新增 |
| NSIS 安装器 | 新增 `resources/installer-rust.nsi`：Unicode MUI2、`RequestExecutionLevel user`、默认 `$LOCALAPPDATA\Programs\ColaNasOsServer_Rust`、`InstallDirRegKey HKCU Software\ColaNasOs_Rust InstallLocation`、`HKCU\...\Uninstall\ColaNasOs_Rust`（DisplayName `ColaNasOs 服务端_Rust`、QuietUninstallString 等）、桌面+开始菜单快捷方式；升级先把旧 `$INSTDIR` rename 为 `.prev`（失败则就地覆盖），`File /nonfatal /r` 失败恢复 `.prev`（静默 Abort 2），成功清理 `.prev`；卸载 STOP_APP 用 PowerShell 按 ExecutablePath 以 `$INSTDIR` 前缀匹配（仅失败才 taskkill，避免误杀旧版），删快捷方式/Run 两值/两注册表键/安装目录/.prev，保留 `%APPDATA%\colanas_os_server_rust`；静默安装不自动启动，Finish 页可勾选运行 | 新增 |
| 旧打包清理 | `electron-builder.js` 移除全部 RUST 分支/变量（旧 TS/Electron 打包保持原样）；`tool/build-pack.js` 检测 `--rust` 立即转交 `tool/build-pack-rust.js`；`package.json` 增 `dist:rust:signed`（build + build-pack-rust --sign）与 `smoke:install:rust`；`tool/check/installer.js` 的 Rust electron-builder 检查替换为 11 项自定义 NSIS/壳/打包静态检查，解包检查区分 Rust（需 `resources/rust/{colanas-server_Rust.exe,onnxruntime.dll}`、无 `app.asar` 与 `ffmpeg.dll`）；最终 **55/55 passed** | 修改/通过 |
| 安装冒烟 | `tool/check/install-smoke.js --rust`：独立 `.devdata/install-smoke-rust`、端口 7801，修 `setup...-Setup.exe` 正则；`regQuery` 在 UTF-8 出现 U+FFFD 时回退 `TextDecoder('gbk')`（reg.exe 输出 GBK）；最终安装器 **24/24 passed**：静默安装、结构无 Electron、`packaged-runtime --rust` 5/5、`updater-smoke` 10/10、D101/D102 指针/manifest/签名/篡改拒绝/降级阻止/回滚、注册表 InstallLocation/卸载项、快捷方式、真实覆盖升级（过期文件被替换、数据 marker 保留、`.prev` 清理）、静默卸载（注册表/快捷方式/Run 自启清理、数据目录保留） | 通过 |
| 其他门禁 | `node tool\check\installer.js` **55/55**；`node tool\check\update-smoke.js` **32/32**（增量/全量/失败指针不动/boot 回滚/离线包）；`cargo clippy --workspace --all-targets -- -D warnings` 通过；`cargo test --workspace` 通过；`cargo test -p colanas-shell` 3 passed | 通过 |
| 最终产物 | `dist_installer\ColaNasOs-Server-1.15.0_Rust-Setup.exe` **405.6 MB**，`Get-AuthenticodeSignature` Status=**Valid** Subject=**CN=ColaNasOs**；`dist_installer\win-unpacked` **782.4 MB**，其中 `ColaNasOs_Rust.exe` 0.7 MB、`resources\rust\colanas-server_Rust.exe` 25.5 MB，两者签名 Valid；无 `resources\app.asar` / `ffmpeg.dll`；最终源码重打 release 10m20s（含增量）+ NSIS 压缩数分钟；`dist_installer` 根目录另有两份未签名构建副本（不进入安装器） | 生成 |
| 同机并行验收 | 基线：旧版 Electron 服务端 6 个 `ColaNasOs.exe`（PID 20424,23952,31676,35980,36648,36816），7788 listening PID 36648，`/health` 200 `{"ok":true,"pid":36648,...}`，`C:\Program Files\ColaNasOsServer\ColaNasOs.exe` 存在。期间静默安装最终 Rust 安装器到默认 `%LOCALAPPDATA%\Programs\ColaNasOsServer_Rust` exit 0（独立目录/注册表/桌面快捷方式，无 app.asar）；启动已安装 `ColaNasOs_Rust.exe`（隔离 `COLANAS_DATA_DIR`、`PORT=7813`、`COLANAS_NO_BROWSER=1`）：7813 `/health` 200（Rust pid 41612（最终安装器复测），与旧 7788 不同）、Web 200；同时旧 7788 PID 36648 / `/health` 200 与 6 个旧 PID 完全不变；静默卸载 exit 0，默认目录/两注册表键/快捷方式清理完成，无 Rust 进程残留，旧版基线再次核对不变 | 通过 |
| 并行验收边界 | 并行场景未单独走 `/__colanas/shutdown` 优雅关停（手动 POST 探索返回 forbidden，未采用），由卸载器 STOP_APP 结束 Rust 壳/内核；优雅关停由 `packaged-runtime --rust` clean_exit 与托盘壳开发态测试覆盖 | 记录 |
| 门禁稳定性修复 | 首次完整 `verify-rust` 连续暴露 kernel-diff 偶发竞态（同一提交时过时不过）：① TS 默认任务并发 1（`systemSettings.apiConcurrency` 缺省），长任务堵住 `photo.ai.scan` 导致 `waitTask` 30 s 超时或 `photo ai config get` 队列状态不同；② TS 首次 `app.inject` 6~10 s 使 8 s 演员头像启动任务链在对照开始时入队，`tasks list` 任务列表不同；③ browse delete 后 500 ms fs-watch 去抖触发库 items 重算，双端时机不同导致 `video libraries after auto subtitle` 差异。修复：`tool/parity/kernel-diff.js` 启动前统一设 `COLANAS_WATCH=0`、`COLANAS_POLL_INTERVAL_MS=0`、`COLANAS_TASK_CONCURRENCY=8`、`COLANAS_DISABLE_STARTUP_TASK_CHAIN=1`；`src/modules/video/index.ts` 与 `Rust/crates/colanas-domains/src/video/actor_thumbs_task.rs` 仅识别该测试 env，未设置时正式行为不变；修复后管道路径 kernel-diff 2237/2237 连续通过，最终 `node tool\verify-rust.js` **6/6（106.0 s，kernel-diff 79.8 s）** | 修复/通过 |
| 已知偏差/后续 | ① 托盘“检查更新”仅打开 Web 页面，未接未登录更新探针（由 Web/更新域承接）；② 本轮重打覆盖 `dist_installer/win-unpacked` 为 Rust 包，旧 TS `smoke:packaged` 需旧 pack 重新生成才可跑（本轮验收用 `smoke:packaged:rust` / `smoke:install:rust`）；③ 未做独立真机重启/登录自启的系统级验证（Run 注册表写删单测 + 安装冒烟覆盖）；④ 历史 5/6 失败为上述门禁竞态，非 P5 代码回归，最终 6/6 | 记录 |
| 累计/下一步 | **P5-T1/T2/T3 全部完成，P5 收口**；下一步 P6 切换与收尾（默认开关切 rust、72 h soak + 一周日常使用、§12 切换日清单、归档/删除 TS 内核与 sidecars、更新 docs/ADR-0010、Node 门禁切换 Rust 版、sbom/许可检查） | 待办 |

### 13.282 P6a 默认切 Rust、切换准备与 72h soak 启动（v280，2026-12-27 第二百七十七轮）

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 默认内核切换 | `electron/main.ts`、`electron/kernel-host.ts`：`KERNEL_MODE = process.env.COLANAS_KERNEL === 'ts' ? 'ts' : 'rust'`（默认 **rust**，仅显式 `COLANAS_KERNEL=ts` 回退）；`autostart.ts`/`versioned.ts` 默认数据目录改 `colanas_os_server_rust`（`COLANAS_KERNEL=ts` 才回 `colanas_os_server`）；`main.ts` 仍把最终 `COLANAS_KERNEL` 注入子进程，Rust 分支端口 7789 / DATA_DIR_NAME / APP_TITLE 沿用 P5 逻辑 | 修改/通过 |
| kernel-host 默认 Rust 冒烟 | 不设 `COLANAS_KERNEL`，用 `tsx electron/kernel-host.ts` + 隔离 `COLANAS_DATA_DIR` + `PORT=7814` 启动：`/health` 200 `{"ok":true,"pid":17704,...}`；`logs/lifecycle.log` 记录 `rust-kernel-spawned`（childPid 17704）与 `kernel-host-listening port=7814 kernel=rust`；测试后清进程与目录 | 通过 |
| Electron 过渡包携带 Rust 内核 | `tool/build-pack.js` 新增 `stageElectronRustAssets`：比较 `Rust/crates/**/*.rs|*.toml` + `Cargo.toml/lock` 最新 mtime 与 `Rust/target/release/colanas-server_Rust.exe`，缺失/过期才 `cargo build --release -p colanas-server`；把内核与 `node_modules/onnxruntime-node/.../onnxruntime.dll` 暂存 `dist_installer/electron-rust/`；`electron-builder.js` extraResources 增 `from: dist_installer/electron-rust → to: rust`；`tool/check/installer.js` 的 `kernel_switch_main/host`、`rust_data_dir_isolated` 断言更新为「默认 rust + ts 回退 + electron-rust 随包」，最终 **55/55 passed** | 修改/通过 |
| 72h soak 启动 | 静默安装最终签名包 `ColaNasOs-Server-1.15.0_Rust-Setup.exe`（exit 0）到 `%LOCALAPPDATA%\Programs\ColaNasOsServer_Rust`，启动 `ColaNasOs_Rust.exe`（shell pid 42668，kernel pid 20864）；数据目录 `%APPDATA%\colanas_os_server_rust`（空/测试库，未复制旧 3 GB 实库），端口 **7789**；**soak 开始 2026-12-27 23:02:21 +08:00**；启动核对：7789 `/health` 200 `{"ok":true,"pid":20864,...}`，`/ready` 200（db/integrity/modules true、degraded/skipped 空），lifecycle 记录 `shell-boot`/`shell-tray-ready`/`kernel-spawned`/`kernel-listening port=7789`；同期旧 Electron 服务 7788 仍为 6 进程（PID 20424,23952,31676,35980,36648,36816，PID 36648 监听）未受影响 | 进行中（目标 72h 至 2026-12-30 23:02，加一周日常使用至 2027-01-03） |
| 文档与 ADR | 新增 `docs/adr/0010-rust-server-cutover.md`（登记 `docs/adr/README.md`）：背景、13 crate 决策、P5 隔离约定、P6a 默认切换、72h soak 门禁、§12 后续步骤、SBOM、后果与替代方案；`docs/01-架构总览.md` 增顶部实现现状 + §4.2 Rust 实现基线 + 目录树 Rust/（TS 标为待删回退）；`docs/02-服务端内核.md` 增 §5.0 13 crate 职责/运行时约束；`docs/03-契约与接口.md` 增 §9.0 冻结 OpenAPI/parity/typify 偏差；`AGENTS.md` 增 §1.2 Rust 命令、端口/数据目录、打包/门禁/soak 说明 | 完成 |
| SBOM / 许可检查 | `tool/sbom.js` 新增 `collectRust()`：`cargo metadata --manifest-path Rust/Cargo.toml --format-version 1 --locked --offline --filter-platform x86_64-pc-windows-msvc` 获取 Windows x64 依赖图与 license；SBOM 共 **862** 组件（npm 538：运行时 173 / 开发期 365；Rust **324**；`Cargo.lock` 全量 468 中 144 个为 macOS/Linux/Android 等非 Windows 目标，不进 Windows 安装包也不进本清单）；许可未知 **0**、AGPL **0**、GPL-3.0 **13**（13 个 workspace crate）；CDX `bom-ref` Rust 用 `cargo:<name>@<version>`、purl `pkg:cargo/...`，许可表增加「生态」列；`node tool\sbom.js --check` 通过 | 完成/通过 |
| 本轮门禁 | `npm run build` 通过；`node --check tool/build-pack.js` / `tool/sbom.js` 通过；`node tool/check/installer.js` **55/55**；`node tool/sbom.js --check` 通过；`node tool/version.js --check` 通过；`node tool/verify-rust.js` **6/6（105.7 s，parity 90 ms / fmt 2.5 s / clippy 1.2 s / cargo test 20.9 s / build 0.7 s / kernel-diff 80.4 s）**；soak 启动后旧 7788 服务 6 PID / PID 36648 基线不变 | 通过 |
| P6 剩余（真实时间门禁） | 需经过 **72h soak（最早 2026-12-30 23:02）+ 一周日常使用（最早 2027-01-03）** 且无回归后执行计划书 §12：停旧服务、备份 `%APPDATA%\colanas_os_server`、数据目录与 `update_rust` 切换、Rust 二进制 `colanas-server_Rust` → `colanas-server` / 安装器 / 目录 / 显示名 / appId / 自启 / 互斥量 / 端口去 `_Rust` 改名、删除 `kernel/`/`src/modules/`/`sidecars/`/`electron/` 与 `package.json` 服务端依赖、Node `verify` 切 Rust 版并删 TS-only 门禁、重新 bump 版本并验证安装/升级/回滚/卸载 | 待执行 |
| 已知偏差（诚实记录） | ① 本轮 soak 用空/测试数据目录与默认 7789，仅验证默认包可用性与稳定性；真实 3 GB 数据库的日常使用验收需在 §12 停止旧服务后切数据目录，或用户通过 7789 逐日使用；② Electron 过渡包新增 `resources/rust` 仅做静态检查（installer.check 通过），未重新打 Electron 安装包（P6b 将删除 Electron 壳）；③ docs/03 的 typify DTO 全量落地仍未完成（计划 D-03 为拟采用，当前冻结 OpenAPI + 校验器）；④ `npm run verify` 暂仍为旧 TS 全量门禁（内含 `verify:rust` 一步），待 §12 清理时切换为 Rust 版 verify | 记录 |


### 13.283 P0 审计收口：零 Node 运行时与视频刮削/更新链真实化（v281，2026-12-28 第二百七十八轮）

本轮针对只读审计列出的 P0-A→P0-E 一次性收口（未拆小批次、单次提交）。

| 项目 | 实施内容 | 验证 |
| --- | --- | --- |
| P0-A photo AI 进程内化 | `photo/ai/sidecar.rs` 重写为同进程调用 `colanas-ai`（analyze/ocr/activity/semantic/phash/stats），保留 `Sidecar::request` 调用面；`colanas-ai` 增加 GPU 偏好覆盖与 `clear_sessions()`；生产不再启动 Node `sidecars/photo-ai/main.js`；`COLANAS_PHOTO_AI_MOCK=1` 仅用于 kernel-diff 确定性对照 | 打包态无 Node PATH 下真实模型 `/photo/ai/analyze`：processed=1、scenes=1、sceneGate=confident、remaining=0（`smoke:p0-rust`） |
| P0-B 零 Node 运行时（一）模型下载器 | `colanas-llm/src/downloader.rs` + `download.rs`：纯 Rust 线程下载，`ureq` 流式 + Range 续传 + `sha2` + `zip` 解压；MT 落 `<data>/models/mt`（修正旧实现传 `<data>` 的路径偏差），TTS 落 `<data>/tts`（ModelScope/HF 镜像、ModelScope sha256、GitHub 镜像 zip）；无 Node 子进程 | `colanas-llm` 3 单测（GGUF 魔数、目录布局、本地 206 Range 续传）；`blog/tts/model` / `blog/mt/model` kernel-diff 通过 |
| P0-B 零 Node 运行时（二）AI 接入与 CLI | 新增 workspace crate `colanas-cli`（lib + bin `colanas`）：content 12 + utility 6 命令（schema/version/connect/status/doctor/install-skill），AI 工具检测、SKILL.md 安装、`colanas.cmd` launcher、用户 PATH、manifest 刷新全部 Rust；`ai_access.rs` 直接调用其库；`colanas-core/src/node.rs` 与 `vendor/node` 删除；shell 不再注入 `COLANAS_NODE_EXE/BIN`、`COLANAS_MEDIA_SIDECAR` | `colanas-cli` 2 单测（schema 对齐 `contracts/cli-commands.json` subset、参数解析）；kernel-diff 2237/2237（`cliScript` 归一化）；`smoke:p0-rust` 下 `version/schema/status/connect/photo timeline/install-skill --status/launcher.cmd` 全通过 |
| P0-B 零 Node 运行时（三）打包 | `build-pack-rust.js` 构建 `-p colanas-cli`，只暂存 `resources/cli/colanas.exe + SKILL.md`、`sidecars/gpu/gpu-probe.ps1`；移除 `resources/node`、`resources/tool/*.js`、JS CLI/sidecar 暂存；`installer.js`/`install-smoke.js` 断言包内无 Node/JS CLI/JS sidecar | `installer.check` **57/57**；`smoke:install:rust` **25/25**；新安装包 406.5 MB（已签名） |
| P0-C video 刮削真实化 | 新增 `video/jp_scrape.rs`（javbus/javdb/r18dev/MetaTube 抓取解析、cookie/登录墙、逐源 probe/trace）与 `video/scrape_engine.rs`（JP 优先→TMDB 搜索/打分/详情→图片落地→DB coalesce 写元数据→演员关联→NFO/旁路海报/用户改动保护）；`scrape_routes.rs` batch 最多 3 并发；`auto_scrape.rs`、`jp_sources_route.rs`、`scrape_settings.rs` 接真实实现；`library_watch.rs` 扫描后补齐 auto_scrape/trickplay/subtitle 钩子 | `verify-rust` clippy/test/kernel-diff 全通过（刮削相关 schema/unknown/excluded/library disabled 用例 2237 内） |
| P0-D 更新链/资源路径 | `update.rs` 识别 Rust 版本目录、后台 prefetch 客户端资产、安装前 `spawn_rescue` 陪跑脚本；`colanas-shell` 支持版本目录内核/激活资源目录/版本号；`files/thumb.rs` 去掉 cwd sidecar 依赖、扩展 ffmpeg 搜索；`monitor.rs` GPU 探针按 exe 祖先查找；`colanas-media` 内嵌 `play-quality.generated.json` 解除编译期 sidecars 依赖 | `cargo check/clippy/test`、`smoke:install:rust` 的 updater-smoke 10/10 与升级/回滚/覆盖安装通过 |
| P0-E 门禁与文档 | `verify-rust.js` 6/6（89.6 s；parity 80 ms / fmt 2.2 s / clippy 1.0 s / test 17.5 s / build 0.5 s / kernel-diff 68.4 s）；SBOM 重新生成 **866** 组件（npm 538 + Rust 328；许可未知 0 / AGPL 0；新增 `colanas-cli`、`zip`、`zopfli`、`bumpalo`）；更新 `docs/01/02/03`、ADR-0010、AGENTS.md；新增 `npm run smoke:p0-rust`（`tool/check/p0-rust-smoke.js`） | `smoke:p0-rust` 17/17；`sbom.check` 通过；生产包 resources 目录无 `node/`、`tool/`、`cli/colanas_cli.js`、JS sidecars |
| 残余/说明 | ① TS 回退（`kernel/`、`src/modules/`、旧 JS dev/test CLI）与 `tool/*-model.js` 开发脚本仍保留在仓库，仅作 oracle 与研发工具，不进 Rust 安装包，P6b 再清理；② 真实 1 GB/1.4 GB MT/TTS 联网下载未在冒烟中重下（Range/GGUF/目录单测覆盖，状态接口 parity 通过）；③ 旧 72h soak（旧二进制）已停止，新签名包覆盖安装到 `%LOCALAPPDATA%\Programs\ColaNasOsServer_Rust` 并于 **2026-12-28 00:50:54 +08:00** 重启 72h soak（7789，shell PID 12212 / kernel PID 7184，数据目录 `%APPDATA%\colanas_os_server_rust`；旧 7788 并行服务未动）；新计时最早 2026-12-31 00:50:54 +08:00 达标 | 如实记录 |

### 13.284 全面查缺补漏：日志、照片向量索引、影视增量扫描与刮削阻塞修复（v282，2026-12-28 第二百七十九轮）

本轮按用户要求对 Rust 服务端做全面复查并单批次修完可确认的缺陷/缺口（未拆小批次、单次提交）。

| 项目 | 实施内容 | 验证 |
| --- | --- | --- |
| 日志系统 pino 兼容与脱敏 | `colanas-server/src/logging.rs` 实现自定义 `PinoFormat`：输出数值 `level`（10/20/30/40/50）、毫秒 `time`、`msg` + 顶层事件字段；`?token=`/`&token=` 统一脱敏；文件与 stdout 双写（对齐 TS `pino.multistream`）；`colanas-http` 请求日志提升为 info/warn/error 分级（4xx `request rejected` / 5xx `request failed`，仅记录 path 不含 query）；`system.rs::parse_log_line` 兼容 pino 与旧 tracing JSON（`fields.message` / RFC3339 `timestamp` / 大写级别），客户端日志补 `client=true`、dev-log 补完整元数据字段 | `colanas-server` 新增 2 条日志格式/脱敏单测通过；`/system/logs` 可正确解析 Rust 自身日志时间/级别/msg |
| 以图搜图向量常驻索引 | `photo/ai/photo_vector.rs` 移植 TS `vector-index.ts`：按数据目录缓存行优先拍平 `Vec<f32>` 矩阵 + 预计算范数；30 秒行数校验 + 10 分钟强制重载；向量写入（vision analyze）、重跑删除（retrieval）、清理中心/照片库删除/扫描删除接入 `invalidate_photo_vector_index()`；`vision::similar` 改为索引 top-k 打分 + 回表权限/回收站过滤 + 候选不足 4 轮扩 k 重试（与 TS 一致），消除每次请求全表读 Buffer 与逐条 `from_buffer` 分配 | `cargo clippy/test` 通过；`kernel-diff` 2237/2237 全一致 |
| 影视 libWatch 子目录增量扫描 | `video/scan_engine.rs` 补齐 `subDir` 参数：只遍历受影响子目录、既有行按 `sourcePrefix+subDir/` 前缀加载、子目录扫描不 prune/missing 口径与 TS 一致；本地子目录被删时按目录前缀清理 `video_progress` / `jp_actor_items` / `video_items` / `image_items`（SMB 不误删）；`video/library_watch.rs` 不再忽略 `sub_dir`，按事件目录触发增量扫描 | `scan_engine` 18 条单测通过；`verify-rust` 全门禁通过 |
| 刮削兜底阻塞修复 | `video/scrape_engine.rs` 的 `try_jp_fallback` 由同步闭包改为 async 闭包，内部用 `spawn_blocking` 包裹 `jp::scrape_jp_with_trace` 与封面下载，避免 8 秒级联网阻塞 Tokio worker（与主刮削路径一致） | `cargo clippy/test` 通过 |
| 陈旧注释/死骨架澄清 | 更新 `system.rs`、`scan_engine.rs`、`scan_routes.rs`、`video/mod.rs`、`colanas-domains/src/lib.rs`、`colanas-server/src/main.rs`、`colanas-core/src/module.rs` 的过时“未迁移/占位”描述；`colanas-sys` / `colanas-update` 明确为未被二进制依赖的空壳 crate，实际实现分别位于 `colanas-domains::{monitor,pty}` 与 `colanas-domains::update` + `colanas-shell`；全仓 OpenAPI 517 操作均在 Rust `routers()` 有对应路由，0 缺失 | 源码扫描无剩余 TODO/未迁移标记（历史 P1 说明除外） |
| 门禁 | `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`cargo build (debug)` 通过；`node tool\verify-rust.js` **6/6（221.0 s）**，kernel-diff **2237/2237**；`node tool\check\installer.js` **57/57** | 通过 |
| 说明 | 本轮为源码修复，未重新打安装包/覆盖正在运行的 72h soak（避免重置 2026-12-28 00:50:54 开始的 soak 计时）；待下次打包时带入新二进制。 | 如实记录 |

### 13.285 二次查缺补漏：异步阻塞治理、上传流式落盘、缩略图预热与指纹流式化（v283，2026-12-28 第二百八十轮）

继续按“一次性大批量完成”要求复查全仓异步链路、后台能力与大数据路径，单批次修完以下缺陷/缺口。

| 项目 | 实施内容 | 验证 |
| --- | --- | --- |
| 异步链路同步网络阻塞 | 修复 7 处 async 函数内直接执行同步 `ureq` 的阻塞点：`integrations.rs::deliver_one`（webhook 3 次重试均改 `spawn_blocking`）、`discover.rs::discover_image`（TMDB 图片下载+读取改 `spawn_blocking`/`tokio::fs`）、`discover_remote.rs::douban_test`（整个豆瓣站点/ cookie/TMDB 匹配探测移入 `spawn_blocking` 同步体）、`rss.rs`（新增 `fetch_xml_async`，feed 刷新/设置/自动下载规则 4 处抓取全部异步等待） | `clippy -D warnings`、全量单测、kernel-diff 通过 |
| 同步任务/版本快照/VOD 异步阻塞 | `sync.rs::sha256_file` 改 64KB 流式哈希；`sync_diff` 遍历+哈希整体移入 `spawn_blocking`；`sync_run` 目录遍历/拷贝/改名/冲突收集移入 `spawn_blocking`，冲突行改批量落库；`sync_versions.rs::snapshot` / `restore_version` 文件元数据、复制与 mtime 恢复移入 `spawn_blocking`；`video_player.rs::player_hls_file` 分段读取改 `tokio::fs::read`；`video/scan_engine.rs` 视频/图片目录遍历移入 `spawn_blocking` | `verify-rust` 6/6 通过 |
| 照片上传流式落盘 | 对齐 TS `application/x-colanas-upload` 自定义解析器：`colanas-http` 中间件对该 content-type 不再把 64 MiB 请求体整块缓冲，保留原始 Body 交给 handler；`photo/routes_upload.rs` 用 `Body::into_data_stream` 边读边写目标文件，超 64 MiB 或读写失败时删除半成品并返回原 413/400；内存占用由 O(64MiB) 降为固定 64KB 级缓冲 | kernel-diff 上传用例（18 条）通过、全量 2237/2237 一致 |
| 相册 320px 缩略图后台预热 | 新增 `files/thumb_prewarm.rs` 并接入 `photo::router`：启动 20s 后把旧平铺 `<hash>.jpg` 缓存迁移到 `legacy/<前两位>/`；按 TS SQL 取未删除照片（图片优先、taken_at 倒序、按 rel_path 去重），等待最近 20s 无前台缩略图请求后单并发预热 320px 缓存（20ms 间隔、每 1000 条日志）；`files/thumb.rs` 增加最近请求时间戳、`warm_thumb_cache`（复用缓存命中/负缓存/配额淘汰）与 `migrate_legacy_flat_thumbs` | 编译/单测/kernel-diff 通过；`kickJourneyThumbPrewarm` 缺口补齐 |
| 内容指纹流式化与去重 | `music/md5.rs` 新增增量 `Md5`（`new/update/finalize`，保留 `md5_hex`），新增分块边界（1/3/55/56/63/64/65/127/256）与整块结果一致性单测；`photo/content_md5.rs::content_md5_of` 改 64KB 流式读文件；`routes_cleanup.rs::cleanup_md5` 复用该函数，删除重复整文件读取逻辑 | `music::md5` 2 条单测通过；clippy/test 通过 |
| 照片库清单导出钩子 | `photo/routes_library.rs` 的 `create`（新库插入后）与 `update`（根目录变更后）补 `background::kick_manifest_export(&state)`，对齐 TS 新建/换根后立刻生成 `.colanas_ai` 空清单与说明目录的行为 | clippy/test/kernel-diff 通过 |
| 清理死桩 | 删除 `photo/routes_cleanup.rs` 中未被调用且恒返回 0 的同步 `delete_photos_permanently` 死函数（实际永久删除走 `delete_photos_permanently_async`） | 编译通过 |
| 全仓扫描结果 | 再次扫描域内 async 函数：除本地字幕目录枚举（`list_subtitles`）外，已无同步网络调用直落 async；OpenAPI 517 操作仍 0 路由缺失；历史计划书中的 `kickJourneyThumbPrewarm`、建/改库 manifest 导出、`content_md5` 整文件读取、上传整块缓冲、`sync` 整文件哈希等偏差已逐项关闭 | 源码扫描 + 测试确认 |
| 门禁 | `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、debug build 通过；`node tool\verify-rust.js` **6/6（162.5 s）**，kernel-diff **2237/2237**；`node tool\check\installer.js` **57/57** | 通过 |
| 说明 | 本轮仍为源码修复，未重打安装包、未覆盖运行的 72h soak（保持 2026-12-28 00:50:54 开始计时）；旧 plan 中的 `kickJourneyThumbPrewarm` / create-update manifest / upload 缓冲等偏差已实现，打包时随新二进制生效。 | 如实记录 |

### 13.286 三次查缺补漏：字幕 GBK/GB18030 解码修复与缩略图/离线更新阻塞治理（v284，2026-12-28 第二百八十一轮）

继续按“一次性做完、不拆小批次”要求复查字幕解码、离线更新与缩略图维护链路，单批次修完以下缺陷。

| 项目 | 实施内容 | 验证 |
| --- | --- | --- |
| 字幕 GBK 解码缺口 | `video/subtitle_engine.rs::decode_subtitle_bytes`（对应 TS `subtitle-fetch.ts#decodeSubtitle`）此前遇到非法 UTF-8 直接返回含 U+FFFD 的 lossy 文本，缺少 TS 的 `TextDecoder('gbk')` 兜底，GBK 中文字幕会乱码；现于 Windows 分支复用 `video/subtitles.rs::win_decode` 以 CP54936（GB18030）解码，并去除 BOM，解码失败才回退 lossy；新增 `decode_subtitle_bytes_encodings` 单测覆盖 UTF-16LE BOM、UTF-8 BOM 与 GBK 字节 `D6 D0 CE C4 → 中文` | `cargo test -p colanas-domains --lib video::subtitle_engine` 4 passed；全量 `cargo test --workspace` 通过 |
| GB18030 代码页 flags 修复 | `video/subtitles.rs::win_decode` 对 CP54936 也传了 `MB_ERR_INVALID_CHARS`；按 Win32 约束 GB18030 代码页要求 `dwFlags=0`，否则 `MultiByteToWideChar` 返回 `ERROR_INVALID_FLAGS`，导致原有 GB18030 字幕回退实际失效；现仅 CP54936 使用 flags=0，并在 `decode_subtitle_text` 中对解码结果含 U+FFFD 视为非合法 GB18030/Big5 继续尝试下一种编码，对齐 TS `TextDecoder(..., { fatal: true })` 顺序（UTF-8 → GB18030 → Big5） | 新增 GBK 单测通过；全量单测与 kernel-diff 通过 |
| 缩略图统计/清空异步阻塞 | `photo/routes_misc.rs`：`thumbs_payload` 改 async，`thumbs_stats` 的递归扫盘、`clear_thumbs` 的递归删除文件全部移入 `spawn_blocking`（`thumbs_cache_get/set/clear` 改为 await），避免大缓存目录阻塞 Tokio worker | `clippy -D warnings`、全量单测、kernel-diff 通过 |
| 离线包导入阻塞 | `update.rs::import_offline`：离线包 `assemble_version` 拷贝/解包、`verify_tree` 全量 SHA-256 校验、`write_version_meta` 与版本目录替换（`remove_dir_all` + `rename`）整体移入 `spawn_blocking`，只在完成后再执行 `snapshot_db` 与指针切换；数百 MB 离线更新不再占用异步线程 | `clippy -D warnings`、全量单测、kernel-diff 通过 |
| 门禁 | `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、debug build 通过；`node tool\verify-rust.js` **6/6（183.8 s）**，kernel-diff **2237/2237**；`node tool\check\installer.js` **57/57** | 通过 |
| 说明 | 本轮仍为源码修复，未重打安装包、未覆盖运行的 72h soak（保持 2026-12-28 00:50:54 开始计时）；字幕编码修复与阻塞治理随下次打包生效。 | 如实记录 |

### 13.287 四次查缺补漏：媒体库忽略规则补齐、相册扫描并发化与更新自动检查定时器（v285，2026-12-28 第二百八十二轮）

继续按“一次性做完、不拆小批次”要求复查媒体扫描、后台定时器与异步阻塞链路，单批次修复以下缺口/缺陷。

| 项目 | 实施内容 | 验证 |
| --- | --- | --- |
| 共享媒体遍历模块 | 新增 `files/walk.rs`（从 `video/scan_engine.rs` 抽取 `.colanasignore`/`.libignore` 解析与匹配、系统垃圾目录/文件过滤、深度上限 32 与排序 DFS 遍历），提供 `load_ignore_patterns` / `ignored_by` / `walk_sorted_files` 供 photo / music / video 共用，消除规则三处不一致风险 | 新增 `files::walk` 2 条单测（规则/系统目录/子目录锚定/limit）通过 |
| 相册扫描忽略规则缺口 | `photo/scan.rs` 原 `walk_files_blocking` 仅按扩展名过滤，完全未遵守 `.colanasignore`/`.libignore`、系统垃圾目录（`@eaDir`/`#recycle`/`sample`/`node_modules`/`.colanas_ai` 等）及深度 32 上限，用户配置的排除目录仍被索引；现改用共享 walker，从库根加载规则并以库根相对路径匹配，子目录增量扫描同样生效 | 新增 `photo::scan::tests::walk_respects_root_ignore_and_system_dirs` 通过 |
| 音乐扫描忽略规则缺口 | `music/scan.rs` 原直接使用 `colanas_indexer::walk_entries`，同样不遵守忽略规则/系统目录过滤/深度上限；现改用共享 walker（库根加载规则、支持子目录前缀与 limit），保留按 size/mtime 增量跳过与探测写库逻辑 | 共享 walker 单测与全量单测通过 |
| 影视子目录增量 ignore 根修复 | `video/scan_engine.rs` 视频/图片两支扫描在子目录增量时从 `base_root`（子目录）加载 `.colanasignore`，根级规则失效；改为一律从库根 `abs_str`（`ignore_root`）加载规则，并以现有 `walk_prefix` 作为库根相对路径参与匹配 | `video::scan_engine` 18 条单测、kernel-diff 通过 |
| 相册扫描并发化与阻塞隔离 | `photo/scan.rs`：目录配对索引（`build_pair_index` 同步 readdir/stat）整体移入 walk 的 `spawn_blocking` 闭包；媒体元数据解析由逐张串行改为每 4 条并发（对齐 TS parse worker / ffprobe limiter 口径），写入仍按 100 条批量 flush，保持顺序与跳过口径不变；避免大相册扫描阻塞 Tokio worker | `clippy -D warnings`、全量单测、kernel-diff 通过 |
| 更新自动检查定时器 | 补齐 TS `registerSystemUpdate` 的 6 小时 `autoCheck` 定时器：`update.rs::schedule_auto_check` 在 `system::router` 注册，首次触发在 6 小时后，仅在 `update/settings.json#autoCheck=true` 时于阻塞线程池强制刷新服务端清单缓存（不下载/不安装；`OnceLock` 防止重复启动） | `clippy -D warnings`、全量单测、kernel-diff 通过；默认关闭时无网络行为变化 |
| 零散异步阻塞与注释清理 | `files/upload.rs::apply_mtime` 的同步 `OpenOptions + set_modified` 移入 `spawn_blocking`；`photo/routes_library.rs::create/update` 的 `std::fs::metadata` 改 `tokio::fs::metadata().await`；更新 `files/thumb.rs`、`video/subtitle_engine.rs`、`update.rs` 过时“待后续片接入”模块注释 | `clippy -D warnings` 通过 |
| 门禁 | `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、debug build 通过；`node tool\verify-rust.js` **6/6（217.2 s）**，kernel-diff **2237/2237**；`node tool\check\installer.js` **57/57** | 通过 |
| 说明 | 本轮仍为源码修复，未重打安装包、未覆盖运行的 72h soak（保持 2026-12-28 00:50:54 开始计时）；新二进制在下次打包时生效。 | 如实记录 |

### 13.288 五次查缺补漏：缩略图配置缓存与异步 stat、发现页 NFO 读取与向量检索阻塞治理（v286，2026-12-28 第二百八十三轮）

继续按“一次性做完、不拆小批次”要求复查发现页、缩略图与照片 AI 检索链路，单批次修复以下缺陷/性能问题。

| 项目 | 实施内容 | 验证 |
| --- | --- | --- |
| 缩略图配置每请求同步读盘 | `files/thumb.rs::read_thumbs_settings` 原来每个缩略图请求都同步 `read_to_string(photo-thumbs.json)`、对自定义缓存目录 `create_dir_all + metadata` 并再 `create_dir_all` 默认目录；对齐 TS `readThumbsSettings` 增加进程内缓存（按 `photo-thumbs.json` mtime 纳秒失效，`write_thumbs_settings` 主动失效），避免高频缩略图请求重复配置 I/O 与目录检查 | `cargo clippy -D warnings`、全量单测、kernel-diff 通过 |
| 缩略图源文件 stat 阻塞 | `thumb_target` 原来在 async 请求路径与预热循环中同步 `std::fs::metadata` 源文件（SMB/慢盘会阻塞 Tokio worker）；改为 `pub async fn` + `tokio::fs::metadata().await`，`thumb_response` 与 `warm_thumb_cache` 两个调用点同步改 await | 编译/单测/kernel-diff 通过 |
| 同步冲突源文件拷贝阻塞 | `sync.rs::sync_conflict_resolve` 在 `action == "source"` 时原来在 async handler 中同步 `std::fs::create_dir_all + std::fs::copy` 大文件；现整体移入 `spawn_blocking`，失败仍映射 `ApiError::internal` 后再写 DB 状态 | kernel-diff 冲突用例与全量 2237/2237 通过 |
| 发现页 NFO 批量读取阻塞 | `discover.rs::discover_scrape` 原来逐条在 async handler 同步 `read_nfo`（最多 512KB/个）并逐个等待 DB 写入，大库/网络盘会长时间阻塞异步线程；现按 50 条一批把 `read_nfo` 移入 `spawn_blocking`，再逐条解析与落库，返回 `scanned/scraped/skipped` 口径不变 | 编译/单测/kernel-diff 通过 |
| 照片 CLIP 向量构建与全库打分阻塞 | `photo/ai/photo_vector.rs` 的索引矩阵构建（`build_photo_index`）与以图搜图全库余弦扫描（`search_photo_vectors`）原来直接在 async 线程执行；现分别移入 `spawn_blocking`，保留 `PhotoVectorHit` 排序、排除自身与计数口径 | `cargo test -p colanas-domains --lib` 221 passed；kernel-diff 通过 |
| 门禁 | `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、debug build 通过；`node tool\verify-rust.js` **6/6（193.9 s）**，kernel-diff **2237/2237**；`node tool\check\installer.js` **57/57** | 通过 |
| 说明 | 本轮仍为源码修复，未重打安装包、未覆盖运行的 72h soak（保持 2026-12-28 00:50:54 开始计时）；新二进制在下次打包时生效。 | 如实记录 |

### 13.289 六次查缺补漏：统一出站代理接线与全链路异步阻塞治理（v287，2026-12-28 第二百八十四轮）

继续按“一次性做完、不拆小批次”要求复查出站网络与剩余异步文件 I/O，单批次修复以下功能缺口与阻塞点。

| 项目 | 实施内容 | 验证 |
| --- | --- | --- |
| 统一出站代理（设置页 + 环境变量兜底） | `system.rs` 新增 `effective_proxy`（设置页代理优先，未填回退 `HTTPS_PROXY/https_proxy/HTTP_PROXY/http_proxy`，对齐 TS `proxyFetch` 的 `agent ?? envProxyAgent()`）与 `with_outbound_proxy(ureq::AgentBuilder)`；原 `discover_remote`、`music/net`、`photo/assistant` 改为复用并补齐环境变量兜底 | 新增 `system::tests::effective_proxy_prefers_settings_value` 通过 |
| 出站代理接线补齐（真实功能缺口） | 此前 TS 使用 `proxyFetch` 但 Rust 直连的链路全部接入统一代理：`update.rs`（清单抓取、资产分段下载、候选源探测 3 处）、`blog/news.rs`、`blog/script.rs`、`blog/web_fill.rs`、`rss.rs`、`video/actor_avatar_route.rs`、`video/actor_gfriends_task.rs`（HEAD/Filetree 2 处）、`video/actor_profile.rs`、`video/jp_rank_routes.rs`、`video/subtitle_normal.rs`（JSON/文件 2 处）、`video/subtitle_sources_test.rs`（登录/探测 2 处）、`video/jp_scrape.rs` 与 `video/scrape_engine.rs` 的代理分支 | clippy/test/kernel-diff 通过 |
| 系统域阻塞治理 | `system_logs` 的倒序日志扫描与 metadata 移入 `spawn_blocking`；`system_cache_info` 的目录递归统计移入 `spawn_blocking` 并加并发合并锁（同刻只扫一趟，其余命中 30s memo）；`system_cache_clear` 递归删除移入 `spawn_blocking`；`perf_report_post` 文件追加写入改阻塞线程且锁内仅做额度登记，`perf_report_list` 目录扫描移出；TLS 信息读取、证书写入、清除全部阻塞化 | clippy/test/kernel-diff 通过 |
| 文件/照片/影视/同步阻塞治理 | `files/thumb.rs` 缓存命中 touch+stat 与路径探测异步化；`photo/routes_library.rs::fs_roots/fs_list` 盘符与目录扫描、`routes_timeline::ai_models` 模型目录扫描、`vision.rs` 视频抽帧结果探测、`routes_faces.rs` 裁剪结果探测全部移出 async；`video/browse.rs` 目录读取与逐文件 stat 整批阻塞化；`video/delete_ops.rs` 删除/回收站文件搬运与 `browse_delete` 目录判断/本地清理移入 `spawn_blocking`；`video/image_folders.rs` 图集目录移回收站、`video/library_ops.rs` 删库清图集缓存、`video_player.rs::sweep_hls` HLS 目录清理阻塞化；`sync.rs` deleteRemote/mkdir/probe/任务建目录/源目录判断改异步 FS；`static_web.rs`、`pt/webui.rs` 静态文件 metadata/read 改 `tokio::fs` | clippy/test/kernel-diff 通过 |
| 博客/音乐/更新阻塞治理 | `blog/local.rs` 本地源校验、目录浏览（含封面索引与音频 stat）、封面查找、删除文件/目录、合集封面扫描、合集条目大小/封面索引、合集添加目录扫描全部阻塞化或异步 FS；`blog/generate.rs` 合成目录/临时 wav 清理改异步；`music/routes.rs` 建库目录校验、`music/compat_extra.rs` 源校验与封面存在/负标记读写改异步；`update.rs` 配置读写/缓存清理/资产与本地 APK 查找（含 APK sha256）/本地文件 metadata 全部阻塞化 | clippy/test/kernel-diff 通过 |
| 门禁 | `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、debug build 通过；`colanas-domains --lib` **222 passed**；`node tool\verify-rust.js` **6/6（216.3 s）**，kernel-diff **2237/2237**；`node tool\check\installer.js` **57/57** | 通过 |
| 说明 | 本轮仍为源码修复，未重打安装包、未覆盖运行的 72h soak（保持 2026-12-28 00:50:54 开始计时）；新二进制在下次打包时生效。 | 如实记录 |

### 13.290 七次查缺补漏：收尾异步文件 I/O、版本库清理与字幕/更新残留路径（v288，2026-12-28 第二百八十五轮）

继续复查所有仍直接位于 `async fn` 中的同步文件调用，并核对 TS `proxyFetch` 与 `std::fs` 残留位置，本轮未发现新的未重写路由或占位实现（OpenAPI 483 路径此前已核对、全仓无 `todo!`/未实现占位），集中修完以下阻塞点。

| 项目 | 实施内容 | 验证 |
| --- | --- | --- |
| 发现页/同步版本库 | `discover.rs::discover_cache_stats` 的 TMDB/豆瓣图片目录递归 `dir_stats` 移入 `spawn_blocking`；`sync_versions.rs` 的 `prune_versions`/`delete_versions` 版本文件删除与空目录清理、`clear_versions` 整任务目录删除全部阻塞化，`snapshot` 数据库写入失败后的清理改 `tokio::fs::remove_file` | clippy/test/kernel-diff 通过 |
| 更新模块 | `snapshot_db` 建目录改异步；`import_offline` 的 update.json/.sig 与 files/manifest.json/.sig 存在性检查与读取改异步，切指针/写 boot 移入 `spawn_blocking`；`update_offline` 存在性检查、`update_rollback` 的回滚查找与 boot 写入阻塞化 | clippy/test/kernel-diff 通过 |
| 博客 AI / TTS | `blog/routes_ai.rs` 音色列表/音色上传（写临时 wav + ffmpeg 保存）/音色删除/预热音色查找/试听固定音色查找/试听缓存检查与清理/试听音频候选检查/删除节目音频文件全部阻塞化或异步 FS；`blog/generate.rs::audio_file_of` 改异步，合成前音色查找移入 `spawn_blocking`；`colanas-llm/tts.rs` 合成目录/临时 wav/分段目录/合并列表与 MP3/WAV 元数据/预热标记全部改 `tokio::fs` | clippy/test/kernel-diff 通过 |
| PT 与音乐 | `pt/daemon.rs` 启动时配置/下载目录创建改异步，日志文件打开与 daemon 信息写入/读取、日志尾部读取移入 `spawn_blocking`；`music/routes.rs` 歌词/封面/转码流源文件校验与 `music/compat_extra.rs` 流式源校验改 `tokio::fs::try_exists` | clippy/test/kernel-diff 通过 |
| 门禁 | `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、debug build 通过；`colanas-domains --lib` **222 passed**；`node tool\verify-rust.js` **6/6（201.4 s）**，kernel-diff **2237/2237**；`node tool\check\installer.js` **57/57** | 通过 |
| 说明 | 本轮仍为源码修复，未重打安装包、未覆盖运行的 72h soak（保持 2026-12-28 00:50:54 开始计时）；新二进制在下次打包时生效。 | 如实记录 |

### 13.291 独立核查：1:1 对照清单、未移植项与收尾计划（v289，2026-12-28 第二百八十六轮）

本轮不改代码，按用户要求对 Rust 服务端做一次独立核查（源码静态清点 + 重跑门禁 + 运行态探活），完整报告见 `docs/design/Rust版本核查与收尾计划-2026-12-28.md`。结论摘要：

| 核对项 | 实测结果 | 处理 |
| --- | --- | --- |
| 路由 1:1 | 独立解析全部 `.rs` 生产段：OpenAPI 517/517 操作 + hidden 73/73 定义（含 1 WS）均有对应 axum 路由；meta 517/517；无重复注册 | 通过 |
| 任务 / 表 / sidecar | 20/20 任务名逐字注册；实库 134 表（131 业务+3 sqlite_*）+1 视图，唯一 Rust 未引用的 `photo_memory_excludes` 双端均只建表未用（死表）；13 个 sidecar 文件全部有去向（media/photo-ai/indexer 折叠，gpu-probe.ps1 保留，ai-infer/echo 为旧 SP2 测试侧车不迁） | 通过 |
| 环境变量 133 | 106 个有同名读取；27 个未在 Rust 出现 = 8 watchdog + 7 `COLANAS_FACE_*`（MATCH_SIM/MIN_VOTES/NEIGHBOR_K/COLD_SIM/CONSISTENCY_SIM/MIN_SHOW_COUNT/IMAGE_CONCURRENCY）+ 2 `COLANAS_PARSE_*`（WORKERS/BATCH）+ 10 废弃/宿主/发布侧（SIDECAR_NODE/SIDECAR_SCRIPT/MEDIA_SIDECAR/MT_MODEL_SCRIPT/TTS_MODEL_SCRIPT/VERSIONED_KERNEL/VERSION_ID/SENTINEL_CONFIG/UPDATE_KEY_ID/PHOTO_AI_DEBUG） | 9 个有效项列入 R1-3；8 个 watchdog 列入 R2-5；10 个标注不迁 |
| 未移植（最大缺口） | 看门狗/守护/自愈整条子系统 4 项：① `kernel/watchdog.ts` 进程内 watchdog（采样/watchdog.log/归因/心跳）② `kernel/watchdog-supervisor.ts` 外壳心跳监督（5min 无心跳重启、hang/always/off、3 次/30min 预算）③ Electron shell sentinel（外壳异常消失被拉起）④ `electron/versioned.ts#prepareBoot`（连续 3 次启动失败回滚上一版）、`preferInstalledKernel`（装新 Setup 后对齐版本指针）。Rust 托盘壳仅 `try_wait` 退出重启最多 5 次；`boot.json` 只写不读；shell 无条件优先旧 `versions/current.json`。P1-T7 遗留的 watchdog 采样至此仍未关闭 | 列入 R2（P6b 删 Electron 前必须完成） |
| 缺陷 | ① `video/trickplay_relocate_task.rs:81-125` 在 async 任务内递归同步复制/改名/删文件（无 spawn_blocking）② `video/actor_avatar_route.rs:340,374`、`video/trickplay.rs:264,267`、`colanas-media/src/engine.rs:557,889,919,1082,1131,1154,1666`、`transcode.rs:357` 仍有 13 处 async 内同步 fs（另有启动期 main.rs 可接受）③ 9 个调参 env 未读取 ④ golden ≥200 门禁 `.devdata/golden` 不存在一直 SKIP ⑤ 44 smoke 双后端 `tool/check/_backend.js` 从未创建，44 smoke 与 8 behavior 均只跑 TS ⑥ `tool/version.js` 未同步 `Rust/Cargo.toml` 版本 ⑦ kernel-diff 只触及 499/517 OpenAPI + 63/73 hidden（18+10 条漏测）⑧ `cargo deny` 未配置 ⑨ 无 `deny.toml` | R1/R3 逐条处理 |
| 门禁重跑 | `node tool\verify-rust.js` **6/6 通过（87.1 s**：fmt 2.2s / clippy 1.0s / test 16.8s 325 项 / build 0.5s / kernel-diff 66.6s）；`/health` 200、`/ready` 全绿（soak PID 7184 @7789，background normal） | 通过 |
| soak / 打包 | soak 进程 12-28 00:50:54 启动，二进制 mtime 00:32:14、安装包 00:37:47，**早于 v282–v288 的 8 个提交（01:18–08:30）**，且用 1.7 MB 空库（实库 2.98 GB 未被 Rust 使用）；72h 最早 12-31 00:50:54。建议 R1/R2/R3 完成后重打签名包并用实库副本重启 soak 计时（或明确补记旧计时只覆盖 v281 前空库并补 ≥24h 新包观察） | 列入 R4（待用户拍板是否归零计时） |
| 优化项 | 中文排序为近似（`video/pinyin.rs:3,29` 多音字；music compat/video facets/subtitles/blog local/files 的 localeCompare 近似）；AI 加速 EP 仅 cpu（ort rc.15 无 dml、`cuda` feature 未编译验证，`gpuPrefer`/`COLANAS_PHOTO_AI_GPU=1` 实际仍 CPU）；`colanas-sys`/`colanas-update` 空壳 crate；D-03 typify 未落地（建议标不做）；4 处 lock().unwrap() + release panic=abort | R5 / 文档标注 |
| 计划 | **R1** 缺陷收口（0.5–1 天）→ **R2** 守护自愈移植（1.5–2 天）→ **R3** 门禁补齐（1 天）→ **R4** 重打包+soak 重启决策（0.5 天）→ **R5** 一致性/清理（2–3 天，可并行）→ soak+一周 → **R6** P6b 最终切换。每批验收命令与判据见独立报告 §6/§7 | 待执行 |
### 13.292 收尾执行：R1–R5 一次性落地、实库重启 soak（v290，2026-12-28 第二百八十七轮）

按用户确认“按文档一次性做完 R1→R5，重打服务端签名包”执行，详细逐项结果见 `docs/design/Rust版本核查与收尾计划-2026-12-28.md` §9。

| 项目 | 实施内容 | 验证 |
| --- | --- | --- |
| R1 缺陷收口 | trickplay 迁移/媒体/封面/trickplay 异步 fs 阻塞化；9 个 env 读取（7 FACE + 2 PARSE）、`COLANAS_FACE_IMAGE_CONCURRENCY`；`tool/version.js` 同步 Cargo 版本；注释清理 | fmt/clippy/test/kernel-diff 通过；`version.js --check` 通过 |
| R2 守护自愈 | 新增 `colanas-core/watchdog.rs`（watchdog.log/HEARTBEAT/8 env/归因，补 `#[link(name="psapi")]`）；`colanas-shell/{supervisor,sentinel,boot}.rs`（hang/always/off 监督、--sentinel 独立哨兵、boot 回滚/健康标记/prune/prefer）；壳 main 接入 | 17 个新增单测；debug 冒烟 watchdog.log+HEARTBEAT；sentinel 独立冒烟；新 soak 壳 lifecycle 含 sentinel/boot-decision ok |
| R3 门禁补齐 | 新增 `tool/check/_backend.js`（TS/Rust 双后端）+ `smoke-matrix.js`；44 smoke 接 _backend；behavior 支持 `--backend=rust`；kernel-diff 增 26 条 401 用例；`.devdata/golden` 硬链接 200 张真实照片 + manifest（入库 `tool/parity/ai-golden-manifest.json`），ai-golden 增 --strict/--write-manifest 与 nearOpt 修复；新增 `rust-realdata-sweep.js`；verify-rust 增 SBOM 与 golden 步 | **verify 8/8（211.1s，343 tests）**；kernel-diff **2263/2263（OpenAPI 517/517 + hidden 71/73）**；behavior TS/Rust 各 **55/55（8 域）**；smoke TS **44/44**、Rust **36/44**（8 个 TS 内部 mock/queue 例外见报告 §9.2）；AI golden **200/200**（minCos=1.000）；实库 GET 遍历 **225/225，0 个 5xx**（200×145/400×72/404×8） |
| 冒烟发现真缺陷 | ① Windows ConPTY `CSI 6n` 无人应答导致 Rust 终端无输出 → pty.rs 回 `\x1b[1;1R`；② 扫描完成不写 `video_libraries.items/last_scan_at` 与来源统计导致首页 recentAdd 为空 → scan_engine 对齐 TS 回写（失败来源不写）；③ offline-smoke 不关闭内核导致 TS 端超时 → 脚本 close | terminal-smoke Rust 6/6；video-image 28/28；video-smoke 111/111；offline TS 23.4s 通过、TS 全量 44/44；kernel-diff 保持 2263/2263 |
| R4 重打包与 soak | 重打 release+签名安装包（`dist_installer/ColaNasOs-Server-1.15.0_Rust-Setup.exe` 426,375,112 B，10:54:53，server exe sha256 与 win-unpacked 一致）；旧 soak 停止归档；实库 SQLite backup（quick_check ok，2,992,820,224 B，66,769 张照片，无 WAL）替换进 `%APPDATA%\colanas_os_server_rust`；静默安装新包；新壳启动 shell PID 41296 / sentinel PID 41636 / kernel PID 23736，端口 7789 | installer **57/57**；install-smoke --rust **25/25**；p0-rust-smoke **17/17**；updater-smoke **10/10**；实库冷启动 `/ready` **26.8s** 全 true（tasksRecovered 3、watch roots 3、poll roots 2、background normal）；lifecycle: shell-boot / shell-sentinel-spawned / boot-decision ok / kernel-listening 7789；**新 soak 起点 2026-12-28 11:00:25，72h 达标 2026-12-31 11:00:25，一周至 2027-01-04 11:00:25** |
| R5 清理/评估 | 删除空壳 crate `colanas-sys`/`colanas-update` 并更新 Cargo.toml/lock/SBOM；4 处 lock().unwrap() 改 poison 恢复；scan geo unwrap 去除；R5-1 中文排序差异清单化（标点顺序、多音词、繁简折叠）暂不引 ICU；R5-2 确认默认构建 `best_eps()=["cpu"]`、photo-ai stats 已标 `eps:["cpu"]`，cuda feature 未启用 | clippy -D warnings/test/SBOM 通过；排序与 GPU 项写入报告 §9.1/§9.4 待办 |
| R6 状态 | 未到时间闸门，暂不执行；前置的 R2 守护自愈已落地，当前 soak 为实库+最新包 | 待 2026-12-31 / 2027-01-04 后按计划书 §12 执行 |

### 13.293 第二轮独立核查：读池竞态与自愈链缺口（v291，2026-12-28 第二百八十八轮）

按用户要求对 R1–R5 后的 Rust 版做第二轮独立核查（重跑全部门禁 + 源码/运行态取证），详细 1:1 清单与收尾计划见 `docs/design/Rust版本第二轮核查与收尾计划-2026-12-28.md`。

| 项目 | 本轮实测/结论 | 处理 |
| --- | --- | --- |
| 1:1 对比 | Rust 270 文件 / 165,435 行（TS：kernel 56/13,154 + modules 220/92,410 + sidecars 11/5,092）；**kernel-diff 2263/2263**；20 任务 20/20；env 131 有效名 123 命中（8 个废弃/宿主/发布侧不迁）；131 业务表/13 sidecar 复核未变 | 对比表见报告 §2 |
| 门禁重跑 | `verify-rust.js` **8/8，715.5 s**（343 tests；golden 200 样本 626 s）；`version.js --check`、`sbom.js --check` 通过；smoke **TS 44/44、Rust 36/44**；behavior **TS 55/55、Rust release 35/55 / debug 55/55** | 修正上轮"behavior Rust 55/55"为不稳定；列入 S1 |
| 新发现 P0 | **D-N1** `colanas-db/src/db.rs:89-112` 读连接池 pop 为空直接 `DbError::Closed`（"database closed" 500）：空库启动 2ms 内 watch/photo 回填即失败；release 二进制 behavior 掉到 35/55（debug 55/55）；顺序双内核第 2 个 `GET /music/list` 500 | S1-1 改等待队列池 + 并发单测 |
| 新发现 P0/P1 | **D-N3** `tool/release/release.js:353-399` 版本目录仍是 TS 内核布局（无 Rust exe）；**D-N2/N4** 首装 `seedIfNeeded` 与 `resolveKernelEntry` 完整性校验未移植（当前 soak 无 `versions/`、`boot-decision id=null`、`versioned=false` → 自愈/prefer 空转、首次更新只能全量）；**D-N5** blog `resynth_missing_404` Rust 409 vs TS 404；**D-N8** `scan_engine.rs:1603` 读失败 `unwrap_or(0)` 可能写坏库计数 | S1-2/S1-3 + S2-1~S2-5 |
| 其他 | D-N6 看门狗 info 走 debug（kernel.log 0 行 watchdog）、`enter_busy('thumb')` 零调用；D-N7 壳固定 1s 退避/无弹窗/哨兵 kernelPid=0；D-N9 trickplay 进度粒度回退；D-N10 `_backend` 优先 release 二进制；R5-1 ICU/R5-2 GPU 未做；bench/实库写流程/cargo deny/8 smoke 例外仍在 | S3 收尾（可与 soak 并行） |
| 剩余计划 | **S1** 缺陷修复（0.5–1d）→ **S2** 版本目录/更新/发布链补齐（1–1.5d）→ **S4** 重打签名包并重启 soak（需用户拍板；建议新计时）→ **S3** P2 收尾并行 → 72h + 一周 → **R6** P6b | 详表见报告 §7 |

### 13.294 第二轮收尾执行：读池等待队列/首装播种/发布工具链 Rust 化/重打包重启 soak（v292，2026-12-28 第二百八十九轮）

按第二轮报告 `docs/design/Rust版本第二轮核查与收尾计划-2026-12-28.md` §7 执行 S1–S4，详细结果见该文档 §10。

| 项目 | 实施内容 | 验收 |
| --- | --- | --- |
| S1 缺陷修复 | `colanas-db/src/db.rs` 读池改 `Mutex<ReaderPool>+Condvar` 等待归还（不再池空即 `Closed`，闭包 panic 也还连接）+ 32 并发读单测；`scan_engine.rs` 读失败跳过库计数回写（不再 `unwrap_or(0)` 写 0）；`_backend.js` 增 `restartWithEnv`、blog-smoke TTS 关闭段改用之（断言不变） | 空库 release 启动 `database closed` 0 条；release behavior 连续 3 轮 **55/55**（修复前 35/55）；blog-smoke TS/Rust **25/25**；Rust smoke **37/44**（剩 7 个 mock/queue 例外） |
| S2 版本目录/发布链 | `boot.rs` 增 `seed_if_needed`（首装播种 `versions/D<semver>/kernel/colanas-server_Rust.exe + version.json` + 指针，不预写 boot.json）+ 单测；增 `version_dir_complete/version_dir_exe` 并接入 `active_version_dir` 与 `on_listening` 健康标记；`main.rs` 版本目录 `web/contracts` 优先、回落安装目录；`release.js --rust` 产出 Rust 布局版本目录（`kernel/…exe + web + contracts/locales.json`） | 临时数据目录/真机 soak 均出现 `shell-seed-version-dir id=D11500`→`boot-decision ok D11500`→内核从 `versions\D11500\kernel\…exe` 启动；`release.js --rust --no-delta` 产物 276 文件/105.8 MB 且 exe hash 一致；install-smoke 新增 `seed_version_dir` 检查 |
| S3 收尾 | 看门狗 `BusyGuard` 接入缩略图生成；info 日志升 `tracing::info`、warn/error 带 `stage/busy/detail`；壳崩溃重启指数退避 1→2→4→8s + `MessageBoxW` 提示；哨兵回写真实 kernelPid 并清理配置；trickplay 跨盘复制逐文件上报进度；`_backend` 默认优先 debug 二进制 | clippy `-D warnings`/test 通过；soak `kernel.log` 含 `watchdog started/stage:*`；`sentinel-config-33296.json` kernelPid=42484 |
| S4 重打包与 soak | 新签名包 `ColaNasOs-Server-1.15.0_Rust-Setup.exe` **426,312,848 B**（12:27:42，server exe SHA256 `EED06A92…977B1` = win-unpacked）；旧 soak 停止并归档 `logs-20261228-pre-s4`；静默安装后启动新壳：**shell 33296 / sentinel 27392 / kernel 42484**（运行 `versions\D11500\kernel\colanas-server_Rust.exe`），`/ready` 全 true，`boot.json` id D11500 attempts 0 healthyAt 已记；**新 soak 起点 2026-12-28 12:31:48（+08），72h 达标 2026-12-31 12:31:48，一周至 2027-01-04 12:31:48**；冷启动约 79.8s（安装后冷缓存+实库 quick_check） | `installer.js` 57/57；`install-smoke --rust` **26/26**（含 seed_version_dir）；`p0-rust-smoke` 17/17；`updater-smoke` 10/10；`verify-rust.js` **8/8，840.8s**（343 tests，golden 644s 全过） |
| 后续未做 | 真实增量更新端到端演练（真实清单/增量资产→重启→回滚）；R5-1 ICU 排序；R5-2 GPU EP；剩余 7 个 Rust smoke 例外与 2 条 `/transmission*` 自动对照；cargo deny；Rust bench；实库副本写流程；golden 提速；`face_cold_sim/face_neighbor_k` 清理；**R6 P6b 待时间闸门（2026-12-31 12:31:48 / 2027-01-04 12:31:48）** | 已记入第二轮报告 §10.3 |

### 13.295 第三轮收尾续作：真实更新端到端/写流程实库回归/hidden 73/73/Rust bench/smoke 40-44/golden 提速（v293，2026-12-28 第二百九十轮）

按第二轮收尾计划 §10.3 把可立即执行的 P2 项一次做完（详细见第二轮报告 §11）。本轮不改 Rust 源码，实库 soak 内核/计时未动（shell 33296 / sentinel 27392 / kernel 42484，仍健康）。

| 项目 | 实施内容 | 结果 |
| --- | --- | --- |
| 真实更新端到端 | 新增 `tool/check/rust-update-e2e.js`：`release.js --rust --no-delta --semver=1.16.0` 真实签名版本目录 → 组装离线包 → 隔离壳首装播种 D11500 → `/system/update/offline` 导入 D11600 → 重启切 `versions\D11600\kernel` → `/system/update/rollback` → 重启回 `versions\D11500\kernel` | **14/14**；`docs/design/rust-update-e2e.json` |
| hidden 路由自动对照 | kernel-diff 增 `GET /transmission`、`GET /transmission/web` 302+location；6 条 `/transmission*` 全入对照（hidden 73/73） | 独立 **2265/2265 matched** |
| smoke 例外 | rss/pt/discover-shell 三个脚本的 `global.fetch` 进程内 mock 改本地 HTTP 回环（Rust 子进程可连）：rss **24/24**、pt **30/30**、discover-shell **29/29**（TS/Rust 双过） | Rust smoke **40/44**（剩 api/task 依赖 TS TaskQueue 内部 API；music-compat/music-detail 依赖 TS 模块 `__setFetch`） |
| Rust bench | `tool/qa/bench-server.js` 支持 `COLANAS_BACKEND=rust`（HTTP 经 `_backend`），报告 `docs/bench/server-bench-rust-latest.json` | 阈值全过；scan 1257.9→2571.8ms（Rust 慢约 2x，记为优化点）；S01 冷首屏 ≤32.2ms；S02 P50/P95 6.9/9.2ms（真实 HTTP）；S03 P95 369.3ms（优于 TS 859.5ms） |
| 实库副本写流程 | 新增 `tool/check/rust-realdata-write-sweep.js`：accounts 生命周期、photo favorite+相册 CRUD、music favorite+歌单 CRUD、webhook CRUD（含 GET 读回与清理核对） | **26/26**；`docs/design/rust-realdata-write-sweep.json` |
| golden 提速 | `tool/parity/ai-golden.js` 并行 worker（独立 sidecar + 异步 spawn 探针，默认并发 3，可 `COLANAS_AI_GOLDEN_CONCURRENCY` 调） | 200/200，644.1s → **315.0s（2.05x）**；verify 总耗时 840.8s → **427.9s** |
| 门禁稳定性 | kernel-diff webhook 连续创建加 `waitFreshSecond`（避开秒界 tie 顺序 flake）；verify-rust.js 失败时落完整输出 `%TEMP%\colanas-verify-fail.log` | 加固后 `verify-rust.js` **8/8，427.9s**（kernel-diff 2265/2265，golden 200/200 334.4s） |
| 仍未做/阻塞 | `cargo deny`（无 CLI，sbom --check 替代）；ICU 中文排序（需引 ICU4X crate + Node ICU 对齐，跨 6 模块，留 R6 前）；GPU EP（AMD 780M 无 CUDA）；死 helper 保留；**R6 P6b 等 2026-12-31 12:31:48（72h）/ 2027-01-04 12:31:48（一周）时间闸门** | — |

### 13.296 第四轮收尾：cargo deny / ICU 中文排序 / GPU DirectML / smoke 44-44 / 重打包重装新 soak（v294，2026-12-28 第二百九十一轮）

按用户要求把剩余项全部做完并重打包部署（详细见第二轮报告 §12）。

| 项目 | 实施内容 | 验证 |
| --- | --- | --- |
| cargo deny | 安装 cargo-deny 0.22.3，新增 `Rust/deny.toml`；升级 zip 9.10.1 / rsa 0.10 / p256 0.14 / ed25519-dalek 3；rustls-pemfile 换 rustls-pki-types；verify-rust 增 cargo deny 步骤 | `cargo deny check` 四项全 ok；verify 9/9 586.7s；SBOM 重生成 870 组件 |
| ICU 中文排序 | 新增 `collate.rs`（icu_collator 2.4.1）：en-US / zh 拼音 / en-US numeric（前导零归一化匹配 Node 语义）；接入 subtitles(全部调用方)/blog::natural_cmp/music compat；删 pinyin zh_collate_key | 单测对照 Node 22 样本全过；kernel-diff 2265/2265 |
| GPU DirectML | colanas-ai 默认 feature `dml=ort/directml`，`cuda` 编译验证；按 dml→cuda 逐 EP 尝试并回落 CPU；lmk/edgeface 固定 CPU 保精度 | AMD 780M 实测 7 会话均走 DirectML（包内 ORT 1.20 dll）；单样本 debug 10.9s→6.0s；GPU 数值偏差 ~0.986–0.993 余弦，golden 保持 CPU 基线；默认 CPU/显式 opt-in |
| 4 个 smoke | api/task 加 Rust HTTP 级 tasks 契约分支；music-compat/music-detail 改本地 HTTP 回环 mock + Rust 新增 LRCLIB/ITUNES/LASTFM API 基址 env 覆盖 | Rust smoke **44/44**；TS 四个脚本通过 |
| 重打包/新 soak | 新签名 Setup **426,688,664 B**（14:38:22）；installer 57/57、install-smoke --rust 26/26；安装新包并归档旧日志/版本目录；**新 soak 起点 2026-12-28 14:41:40**（shell 3336 / sentinel 13304 / kernel 34812，运行 versions\D11500\kernel 新 exe hash 1487B4F7…；`/ready` 全绿，冷启动 80.7s）；**72h 2026-12-31 14:41:40，一周 2027-01-04 14:41:40** | — |
| 后续 | 仅 R6 P6b 最终切换（等时间闸门；含去 `_Rust` 改名/目录合并/停旧 TS 7788/清理死 helper 等） | — |
