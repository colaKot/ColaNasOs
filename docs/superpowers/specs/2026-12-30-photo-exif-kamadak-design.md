# 照片 EXIF 解析切换 kamadak-exif：使用与优化方案

- 日期：2026-12-30（v4 细化优化版）
- 范围：ColaNasOs Rust 服务端（`Rust/crates/colanas-domains/src/photo/exif.rs`）
- 状态：已批准（2026-12-30，用户确认：接受 MEDIA_VER 3→4 重扫；O2 放二期）
- 配套实施计划：`docs/superpowers/plans/2026-12-30-photo-exif-kamadak-exif.md`
- 触发：群内讨论指出 Rust 服务端照片 EXIF 为手写零依赖解析，建议改用 Rust 现成库 `kamadak-exif` / `image`

## 1. 意图与背景

现状的 Rust 照片元数据解析（`photo/exif.rs`，约 1350 行，注释写着“零依赖图片元数据解析”）是自己实现的：

- **JPEG**：扫描 APP1 段，手写 TIFF/IFD 遍历，读拍摄时间（DateTimeOriginal / DateTimeDigitized）、GPS 经纬度、Make/Model/LensModel/Software、Orientation、ISO、光圈、快门、焦距，以及 SOF 宽高。
- **PNG**：只读 IHDR 宽高，不读 eXIf。
- **HEIC / HEIF / AVIF / WebP / TIFF / GIF / BMP**：`read_image_meta` 对非 jpg/png 直接走 `ParsedImage::default()`——**不读 EXIF，也不读宽高**。
- **非 EXIF 逻辑**：文件名日期解析回退、mtime 回退（`scan.rs` 的 `flush_batch` 里做）、配对视频（同目录同名 mov/mp4）、动态照片/实况照片内嵌视频检测（MotionPhoto / MicroVideoOffset / 末尾 ftyp 扫描 / HEIF `mpvd` 盒子 / JPEG 尾部内嵌 mp4）、视频 ffprobe、geohash 编码。
- 测试：文件内仅 3 个 `#[test]`（geohash、文件名日期、mime）。

直接影响：iPhone 默认拍的 HEIC 照片、安卓部分 WebP/AVIF、带 eXIf 的 PNG，在时间线里只能按文件名/文件时间归类，地图没有 GPS 点，年度报告没有相机型号，属性面板的 EXIF 区全空或只有尺寸。群友“好难想名啊”应该就是碰到这类漏解析后翻到了这段手写代码。

## 2. 目标 / 非目标 / 反目标

### 目标

1. 引入 `kamadak-exif` 0.6.2（纯 Rust，BSD-2-Clause）统一读取 EXIF，覆盖 JPEG、PNG（eXIf）、WebP、HEIF（HEIC/AVIF）、TIFF。
2. 映射回现有 `ImageMeta` 字段，对外字段语义和 `GET /api/v1/photo/exif` 的 JSON 结构不变。
3. 保留全部非 EXIF 逻辑：文件名日期回退、配对视频、动态照片/实况照片检测、视频 ffprobe、geohash。
4. 扫描性能不明显回退：JPEG 路径仍在内存里解析，不整图读入、不额外读盘；其它格式只让库按需 seek 读元数据区。
5. 老库能平滑吃到新解析结果（通过 `MEDIA_VER` 重扫）。
6. 对恶意构造的 EXIF 有兜底：解析失败或超时降级为“无 EXIF”，不 panic、不拖死扫描。
7. 依赖合规：更新 Cargo.lock、SBOM 与第三方许可清单。

### 非目标

- 不引入 `image` crate（理由见 §4）。
- 不改 TS legacy 实现（`src/modules/photo/exif.ts` 视为旧回退路径）。
- 不做 RAW（cr2/nef/arw/dng 等）扩展，`is_image_file` 白名单保持不变。
- 不在本次扩展前端属性面板字段（新增字段见优化项 O4，需客户端配合）。
- 不重构 `video/scan_engine.rs` 里那份重复的 JPEG/TIFF 日期解析（列为 O3）。

### 反目标（做到就算失败）

- 为了引库让扫描变慢：每张图多读文件、把整图读进内存、在 tokio worker 上做同步阻塞 IO。
- 破坏 JPEG 现有解析：拍摄时间差 1 秒或差 8 小时、GPS 精度明显变化、空字符串写进 DB（`Some("")` 而不是 `None`）。
- 依赖膨胀（引入 `image` 及其解码器树）。
- 换库后把文件名日期、动态照片、配对视频等手写逻辑顺手删掉。

## 3. 现状调研（关键事实）

| 项 | 现状 |
|---|---|
| 调用链 | `photo/scan.rs` → `read_media_meta` → `read_image_meta`（async 读头 256KB；JPEG >3MB 额外读 4MB 做尾部 mp4 检测；有 live hint 读尾 4MB）→ `parse_jpeg` / `parse_png` |
| 按需属性 | `photo/routes_timeline.rs` 的 `/api/v1/photo/exif` 调 `read_image_meta` 实时取字段（`width/height/mime/takenAt/camera/make/lens/software/orientation/iso/fNumber/exposureTimeSec/focalLengthMm/latitude/longitude`） |
| 缓存失效 | `photo_items.media_ver` 与 `exif::MEDIA_VER`（当前 = 3）比较，`prev.media_ver >= MEDIA_VER` 才跳过；升级常量即可触发重扫，无 schema 迁移 |
| 拍摄时间入库 | `flush_batch`：`meta.taken_at` 在 `(86400, now+2天)` 内才采用，否则回落 `mtime/1000`；`geohash2..7/8` 由 `latitude/longitude` 计算；`camera` 单列入库（`make/lens/software/iso/...` 只在实时属性接口返回） |
| 并发 | 扫描按 `parse_workers()` 分块 `join_all`；当前解析都是 async 读头、CPU 计算很轻 |
| 时区 | `local_epoch(y,mo,d,h,mi,s) = civil_to_days*86400 + ... - crate::video::scan_engine::local_offset_seconds()`（按服务器本地时区解释 EXIF 墙钟时间） |
| 重复实现 | `video/scan_engine.rs`（约 546–735 行）另有一份 JPEG/TIFF EXIF 日期解析（`jpeg_exif_taken_at` 等），供视频/实况扫描用 |
| 依赖管理 | `Rust/Cargo.toml` `[workspace.dependencies]` 集中管理；`Cargo.lock` 已提交；`docs/sbom/sbom.cdx.json`、`docs/sbom/third-party-licenses.md` 需同步 |
| 工程约束 | edition 2024、rust-version 1.101；kamadak-exif MSRV 1.60，兼容 |

### 手写解析的具体缺口

1. 非 JPEG 的 EXIF 全缺；HEIC/WebP/AVIF/TIFF/GIF/BMP 连宽高都没有（只有 JPEG SOF、PNG IHDR 有尺寸）。
2. 只认 DateTimeOriginal / DateTimeDigitized，忽略 `OffsetTime*`、`SubSecTime*`：跨时区拍的照片时间会差几小时；也不认 IFD0 的 `DateTime` 兜底。
3. GPS 只做度分秒换算，没有海拔/方向；不做 0,0 / 超范围校验。
4. 只读固定 12 个字段；35mm 等效焦距、镜头厂商、GPS 海拔等未读。
5. 手写 IFD 遍历没有深度/条目数上限，同样存在恶意 EXIF 拖慢解析的风险（换库本身不自动解决，需要外层兜底）。
6. 只有 3 个单测，没有带 EXIF 的 JPEG/PNG/HEIC 样本用例。

### kamadak-exif 事实核对

- 仓库 github.com/kamadak/exif-rs，crates.io 包名 `kamadak-exif`（库名 `exif`），最新 0.6.2（2026-11），BSD-2-Clause，累计 2100 万+ 下载，被 861 个 crate 依赖。
- 纯 Rust，约 4900 行，运行时依赖仅 `mutate_once`（BSD-2-Clause）。
- API：`Reader::new().continue_on_error(true).read_from_container(&mut r)`（`r: std::io::BufRead + std::io::Seek`），自动识别 JPEG / TIFF / HEIF(HEIC/AVIF) / PNG / WebP；`Error::distill_partial_result` 可拿部分结果；支持 EXIF 2.32 / DCF 2.0。
- 已知限制：**不提供像素尺寸**（`Exif` 只有 `buf/fields/little_endian/get_field`）；Mozilla 2026-10 审计指出对恶意构造的 EXIF/ISOBMFF 不做资源上限（嵌套 IFD 扇出、单条超大值、iloc extent 扇出约 3.5s CPU / 128KiB 构造文件）。
- 许可与 GPL-3.0 兼容，仅需在 SBOM 与第三方许可清单补 BSD-2-Clause 条目。

## 4. 方案对比

| 方案 | 内容 | 结论 |
|---|---|---|
| **A. 只引 kamadak-exif（推荐）** | 替换 EXIF 字段读取；JPEG 保留手写 SOF 尺寸，PNG 保留 IHDR；多格式 EXIF 交给库；保留全部非 EXIF 逻辑；加超时兜底、升级 MEDIA_VER、补测试与 SBOM | 依赖最小（+2 crate），收益集中，风险可控 |
| B. kamadak-exif + image | 用 `image` 补尺寸/解码 | 拒绝，见下方说明 |
| C. 继续手写，只补 HEIC/WebP | 自己写 ISO BMFF / RIFF chunk 解析 | 拒绝：工作量和维护面更大，正是本次想消除的问题 |
| D. 调外部 exiftool/exiv2 进程 | 扫描时起外部进程 | 拒绝：2 万张照片的进程启停开销大，且要多带一个二进制分发 |

**为什么不用 `image`（方案 B 被拒的理由）**

1. `image` 是像素解码/编码/缩放库，不是 EXIF 库：时间、GPS、镜头、曝光这些字段它不解析，引了它也省不掉 `kamadak-exif`。
2. `image 0.25` 的格式列表是 avif、bmp、dds、exr、ff、gif、hdr、ico、jpeg、png、pnm、qoi、tga、tiff、webp——**没有 HEIC/HEIF**，恰恰缺我们最想补的 iPhone 格式（AVIF 解码还要额外开 `avif-native` 走 dav1d 或 `avif` 走 ravif）。
3. 体量和依赖重：约 2.7 万行 Rust、300KB 源码；默认 features 打开全部 15 种格式解码器（含 ravif、rayon、exr、gif、png、tiff、webp 等），即使 `default-features = false` 也带 bytemuck、byteorder-lite、moxcms、num-traits。
4. 我们唯一可能用到它的是 O2“补 HEIC/WebP/AVIF 像素宽高”：`imagesize` 这类零依赖只读文件头的库或手写约 60 行（ISO BMFF `ispe` + RIFF `VP8X`）即可，不需要几十个解码器。以后服务端真有缩略图兜底解码/转码需求再引 `image` 才划算（当前缩略图和转码走 ffmpeg/media 管线）。

## 5. 详细设计（方案 A）

### 5.1 依赖与合规

- `Rust/Cargo.toml`：

  ```toml
  [workspace.dependencies]
  kamadak-exif = "0.6.2"
  ```

- `Rust/crates/colanas-domains/Cargo.toml`：`kamadak-exif = { workspace = true }`（仅 `colanas-domains` 使用，不扩散）。
- `Cargo.lock` 更新（新增 `kamadak-exif 0.6.2`、`mutate_once 0.1.x`）。
- `docs/sbom/sbom.cdx.json` 增加两个 `cargo` 组件；`docs/sbom/third-party-licenses.md` 增加 BSD-2-Clause 条目与版权声明文本。
- 风险预案：库为单一维护者项目，因此**所有调用收敛到一个内部函数** `parse_exif_from_reader`，出问题时可局部回退，不影响其它模块。

### 5.2 代码结构（均在 `photo/exif.rs` 内，不新增源文件）

保留不动：

- `is_image_file / is_video_file / mime_of / extension_of`
- `ImageMeta` 结构体与 DB 字段映射（无新增字段）
- `parse_file_name_date`、`local_epoch`、`valid_date`、`geohash_encode`
- `detect_embedded_video`、`detect_trailing_jpeg_mp4`、`scan_ftyp`、`find_mpvd_box`、`has_live_hint`
- `read_video_meta`（ffprobe）、`build_pair_index`、`read_media_meta`

删除（约 450 行手写 TIFF 遍历）：

- `tiff_view / ascii_value / section / rational_at / dms_to_deg / read_tiff_gps / ifd_entries / read_tiff_date / read_tiff_ascii / tiff_short / tiff_rational / read_tiff_details / be_u32_le / ParsedImage` 中的 EXIF 填充逻辑
- `parse_jpeg` 只保留段扫描里的 **SOF 宽高**部分（改名 `jpeg_dimensions(head) -> (Option<i64>, Option<i64>)`，约 30 行）
- `parse_png` 只保留 IHDR 宽高部分（改名 `png_dimensions(head)`）
- `parse_exif_date(text)` 保留并小改：抽出 `parse_exif_date_parts(&str) -> Option<(i64,i64,i64,i64,i64,i64)>`（校验同 `valid_date`），`parse_exif_date` 调用它 + `local_epoch` 维持旧行为；`parse_offset_time("±HH:MM") -> Option<i64>` 为新增辅助函数

新增函数：

```rust
/// 用 kamadak-exif 从容器读取 EXIF，映射成现有 ParsedImage（width/height 由外部填）
fn parse_exif_from_reader<R: std::io::BufRead + std::io::Seek>(r: &mut R) -> ParsedImage

/// 按格式选择内存 Cursor 或（spawn_blocking+timeout）文件读取，失败一律返回默认值
async fn parse_container_exif(path: &str, ext: &str, head: &[u8], jb: Option<&[u8]>) -> ParsedImage
```

`parse_exif_from_reader` 内部骨架（实现时按此写）：

```rust
use exif::{In, Reader, Tag, Value};

let reader = Reader::new().continue_on_error(true);
let exif = match reader.read_from_container(r) {
    Ok(e) => e,
    Err(e) => match e.distill_partial_result(|_errs| {}) {
        Ok(partial) => partial,
        Err(_) => return ParsedImage::default(),
    },
};
```

字段映射（统一规则：ASCII 去尾部 `\0` 与空白，空串 → `None`；数值非法/非有限/0 分母 → `None`）：

| ImageMeta 字段 | kamadak-exif 标签（`In::PRIMARY`） | 取值与处理 |
|---|---|---|
| `taken_at` | `DateTimeOriginal` → 回退 `DateTimeDigitized` → 回退 `DateTime` | `Value::Ascii` 取首个字符串去 `\0` → `parse_exif_date_parts` + `valid_date`（拒 1899/2082 等）；再找 `OffsetTimeOriginal`（回退 `OffsetTime`）：<br>· 有偏移（`±HH:MM`）：按真实 UTC 计算 `civil_to_days(y,mo,d)*86400 + h*3600+mi*60+s - offset_secs`<br>· 无偏移：沿用 `local_epoch(...)`（与现在完全一致） |
| `latitude` / `longitude` | `GPSLatitude` + `GPSLatitudeRef`、`GPSLongitude` + `GPSLongitudeRef` | `Value::Rational` 至少 3 项：`d + m/60 + s/3600`；ref 为 `S`/`W` 取负；校验 `lat∈[-90,90]`、`lng∈[-180,180]`；(0,0) 视为无效 → 都 `None` |
| `camera` | `Model` | ASCII trim `\0`/空白 |
| `make` | `Make` | 同上 |
| `lens` | `LensModel`（无则 `LensMake` 与 `LensModel` 不拼，仅回退 `LensMake`） | 同上 |
| `software` | `Software` | 同上 |
| `orientation` | `Orientation` | `value.get_uint(0)`，只接受 1..=8，否则 `None` |
| `iso` | `PhotographicSensitivity`（0x8827，别名 ISOSpeedRatings） | `value.get_uint(0)`（库自动兼容 BYTE/SHORT/LONG） |
| `f_number` | `FNumber` | `Value::Rational` 首项 `to_f64()`，需 `is_finite && > 0.0` |
| `exposure_time` | `ExposureTime` | 同上 |
| `focal_length` | `FocalLength` | 同上 |

复用现有 `ParsedImage` 结构体（不新增 `ImageMeta` 字段），只填上表 10 个字段；`mime / media_kind / live_* / duration_ms / width / height` 由外部照旧填。

读取策略（关键：只在必要时读盘，且不阻塞 tokio worker）：

| 格式 | 读取方式 | 原因 |
|---|---|---|
| JPEG | 复用已读入的头部缓冲（256KB；>3MB 的 JPEG 把现有 `jb` 4MB 缓冲提升到外层变量一并传入），`std::io::Cursor::new(buf)` 调 `parse_exif_from_reader`，**不额外读盘** | EXIF APP1 必在 SOI 之后，头部足够 |
| TIFF | `Cursor::new(head)` | IFD0 位于文件开头 |
| PNG | `spawn_blocking` + `BufReader<File>` + `tokio::time::timeout(1500ms)` | `eXIf` chunk 允许出现在 IDAT 之后，头部缓冲不保证覆盖 |
| WebP | 同上 | EXIF chunk 常在图像数据之后（RIFF 顺序无强制） |
| HEIC / HEIF / AVIF | 同上 | ISOBMFF `iloc` 可指向文件任意 offset，必须可 Seek |

伪代码：

```rust
async fn parse_container_exif(path: &str, ext: &str, head: &[u8], jb: Option<&[u8]>) -> ParsedImage {
    match ext {
        "jpg" | "jpeg" => {
            let buf = jb.unwrap_or(head);
            parse_exif_from_reader(&mut std::io::Cursor::new(buf))
        }
        "tif" | "tiff" => parse_exif_from_reader(&mut std::io::Cursor::new(head)),
        "png" | "webp" | "heic" | "heif" | "avif" => {
            let p = path.to_string();
            match tokio::time::timeout(
                std::time::Duration::from_millis(1500),
                tokio::task::spawn_blocking(move || {
                    let f = std::fs::File::open(&p).ok()?;
                    let mut br = std::io::BufReader::with_capacity(64 * 1024, f);
                    Some(parse_exif_from_reader(&mut br))
                }),
            ).await {
                Ok(Ok(Some(m))) => m,
                _ => ParsedImage::default(), // 超时 / 错误 / panic 都降级
            }
        }
        _ => ParsedImage::default(),
    }
}
```

`read_image_meta` 改动点：

1. 读头/读尾、`detect_embedded_video`、`detect_trailing_jpeg_mp4`、`has_live_hint` 全部不动。
2. 把现在 `if is_jpeg { parse_jpeg(&head) } else if is_png { parse_png(&head) } else { default }` 替换为：
   - `let (width, height) = if is_jpeg { jpeg_dimensions(&head) } else if is_png { png_dimensions(&head) } else { (None, None) };`
   - `let parsed = parse_container_exif(file, &ext, &head, jb.as_deref()).await;`
   - 组装 `ImageMeta`：`width/height` 用上面结果，其余 10 个 EXIF 字段用 `parsed`，`taken_at = parsed.taken_at.or_else(|| parse_file_name_date(file))`。
3. `/api/v1/photo/exif` 路由不改；`read_video_meta` / `read_media_meta` 不改。

#### 5.2.1 改造后 `read_image_meta` 的目标流程

```
读文件头 256KB → head；size==0 时取 metadata.len()
if has_live_hint(&head, file) → 读尾部 min(size, 4MB) 到 tail
else if jpg/jpeg 且 size > 3MB → 读前 min(size, 4MB) 到 jb，跑 detect_trailing_jpeg_mp4
计算 is_jpeg（扩展名或 FF D8 魔数）、is_png（扩展名或 PNG 魔数）
(width, height) = is_jpeg ? jpeg_dimensions(&head) : is_png ? png_dimensions(&head) : (None, None)
parsed = parse_container_exif(file, &ext, &head, jb.as_deref()).await   // 扩展名决定分支
live = trailing.or(detect_embedded_video(&head, size, tail, &ext))
→ ImageMeta { width, height, taken_at: parsed.taken_at.or(parse_file_name_date), mime: mime_of(file),
              latitude, longitude, camera, make, lens, software, orientation, iso, f_number,
              exposure_time, focal_length 全部取自 parsed；media_kind/live_*/duration_ms 逻辑不变 }
```

#### 5.2.2 库内部行为核对（实现时要心里有数）

读 kamadak-exif 0.6.2 `reader.rs` 源码确认：

- `read_from_container` 先读 4096 字节判格式：
  - **JPEG**：`jpeg::get_exif_attr(chain)` 顺序扫段找 APP1，遇到 SOS 停；`Cursor` 里 256KB 头足够覆盖 EXIF（APP1 在 SOI 后）。
  - **TIFF**：判定后 `reader.read_to_end(&mut buf)` 会把输入流剩余内容全读进内存 —— 所以我们只喂 256KB 头部 `Cursor`（IFD0 在文件开头），**绝不能把整文件 `File` 喂给它**。
  - **PNG / WebP**：`png/webp::get_exif_attr(chain)` 顺序扫 chunk 遇到 EOF 会返回错误；`eXIf` / `EXIF` chunk 可能在 IDAT/图像数据之后，所以这两种格式用文件 `BufReader` 读取，不用头部缓冲。**WebP 的 EXIF chunk 负载是裸 TIFF 块（以 `II*\0` / `MM\0*` 开头，无 `Exif\0\0` 前缀）**，`read_raw` 直接按 TIFF 解析。
  - **HEIF（heic/heif/avif）**：`seek(Start(0))` 后 `isobmff::get_exif_attr(reader)`，按 `iloc` 的 extent 偏移按需 seek 读 EXIF item，所以必须给可 Seek 的文件流（不能给内存头部）。
- 拿到的 EXIF 块统一进 `tiff::parse_exif`：只认 TIFF 头（`II*\0` / `MM\0*`）；JPEG 的 `Exif\0\0` 前缀由 `jpeg::get_exif_attr` 剥掉。

#### 5.2.3 函数增删清单（`photo/exif.rs`）

| 动作 | 函数/常量 | 说明 |
|---|---|---|
| 新增 | `parse_exif_from_reader<R: BufRead + Seek>(&mut R) -> ParsedImage` | 唯一调用 kamadak-exif 的地方 |
| 新增 | `parse_container_exif(path, ext, head, jb) -> ParsedImage`（async） | 按扩展名分派内存/文件+超时；失败返回默认 |
| 新增 | `parse_exif_date_parts(&str) -> Option<(y,mo,d,h,mi,s)>`、`parse_offset_time(&str) -> Option<i64>` | 从旧 `parse_exif_date` 拆出；后者保留原行为 |
| 新增 | `exif_ascii_trim / exif_rational_f64 / exif_uint / exif_gps_coord / exif_taken_at` | 字段映射 helper（私有） |
| 新增 | `ParsedImage::is_empty(&self) -> bool` | 判断是否全空（debug 日志用） |
| 新增 | `const EXIF_PARSE_TIMEOUT: Duration = 1500ms` | 超时预算 |
| 改写 | `parse_jpeg` → `jpeg_dimensions(head) -> (Option<i64>, Option<i64>)` | 只留 SOF 扫描 |
| 改写 | `parse_png` → `png_dimensions(head) -> (Option<i64>, Option<i64>)` | 只留 IHDR 读取 |
| 改写 | `read_image_meta` | 接线见 5.2.1，其它逻辑不动 |
| 改写 | `parse_exif_date` | 内部改为调 `parse_exif_date_parts` + `local_epoch`，行为不变 |
| 删除 | `tiff_view / ascii_value / section / rational_at / dms_to_deg / read_tiff_gps / ifd_entries / read_tiff_date / read_tiff_ascii / tiff_short / tiff_rational / read_tiff_details / be_u32_le` | 约 450 行，被库替代 |
| 不动 | 其它所有函数与 `ImageMeta` 结构体 | — |

#### 5.2.4 字段映射的边界细节

- `taken_at`：`DateTimeOriginal` → `DateTimeDigitized` → `DateTime`，取第一个能通过 `parse_exif_date_parts`+`valid_date` 的值；`OffsetTimeOriginal` → `OffsetTime` 取第一个合法 `±HH:MM`；无偏移时用 `local_epoch`（与旧版逐秒一致），有偏移时 `civil_to_days*86400 + h*3600 + mi*60 + s - offset_secs`。
- `lens`：`LensModel` 为空时回退 `LensMake`；两者都空 → `None`。
- `GPS`：`lat` 合法而 `lng` 非法（或反之）时**两者都丢弃**（避免半对坐标）；`Ref` 缺失按正方向；`(0,0)`、`lat∉[-90,90]`、`lng∉[-180,180]` 全部丢弃。
- 字符串：`Value::Ascii` 取第一段字节 `String::from_utf8_lossy` 后 `trim_matches(|c| c=='\0' || c.is_whitespace())`，空串 → `None`。
- 数值：`FNumber / ExposureTime / FocalLength` 取 `Value::Rational` 第一项；`to_f64()` 后必须 `is_finite() && > 0.0`（0 分母得 inf、0/1 得 0 都被丢弃）。`ISO` 用 `get_uint(0)`，`0` 允许保留还是丢弃：按旧实现（旧实现 `tiff_short` 返回 0 会保留），统一为 **0 视为无效 → None**（写入测试 `exif_iso_zero_becomes_none`）。
- `Orientation`：只接受 `1..=8`。

### 5.3 缓存与重扫

- `MEDIA_VER` 由 `3` 改为 `4`。
- 机制：`scan.rs` 按 `prev.media_ver >= MEDIA_VER && !probe_missing` 判断是否跳过；旧记录 `media_ver=3 < 4` 会重新进 `needs` → `read_media_meta` → `flush_batch` 写回所有字段并写 `media_ver=4`。
- 结果：HEIC/WebP/PNG 新补的 `taken_at`（时间线归月）、`latitude/longitude + geohash2..7/8`（地图打点）、`camera`（年度报告）才会真正进库；`make/lens/software/iso/f_number/exposure_time/focal_length/orientation` 走实时接口，无需重扫也能看到。
- 成本：JPEG 读盘量与现在完全一致（256KB 头、可选 4MB 尾检测）；HEIC 等按需 seek 读元数据区；2 万张库估计分钟级，远小于视频 ffprobe 扫描。
- 无需 DB 迁移、无需回填脚本、无 schema 变化。
- 回滚兼容：回退到旧代码后 `media_ver=4 >= 3`，不会重复重扫；DB 里多出的新值无害。
- 重扫期间 UI 正常（扫描是增量 upsert，不删已有记录）。

### 5.4 安全与性能防护（必须实现）

针对 kamadak-exif 已知的无资源上限问题：

1. **只在必要时用文件读取**：JPEG/TIFF 走内存 `Cursor`（头部缓冲限长 256KB/4MB），不给库无限输入。
2. **文件读取走 `spawn_blocking` + `tokio::time::timeout(1.5s)`**；超时/错误/panic 都丢弃结果、返回“无 EXIF”，保证扫描不被单张图拖住。说明：blocking 线程不能被强杀，最坏情况是该线程自然跑完，但调用方 1.5s 后已继续；并发受现有 `parse_workers()` 限制，最多占用对应数量的线程。
3. **不启 RAW/未知格式**：只对 `is_image_file` 白名单内扩展名触发；不把新解析外扩到未支持格式。
4. **失败降级**：任何 Err/panic/超时都回退 `ParsedImage::default()` + 文件名日期，绝不 panic 出扫描任务。
5. 性能目标（验收口径）：
   - 2 万张混合库（以 JPEG 为主）扫描新增耗时 ≤ 现状 +10%，单张 JPEG 额外 CPU < 1ms。
   - HEIC 单张解析 P50 < 20ms、P99 < 200ms（本地 SSD）；无额外整文件读入。
   - 不新增 JPEG 的磁盘读量（与现在逐字节一致）。
6. 可观测性：`parse_container_exif` 在 debug 日志里记录 `ext + 分支(ok/timeout/err) + 耗时ms`（用 `tracing::debug!`，不刷屏）；O5 的扫描计数为后续项。
7. 实现注意：
   - `tokio::time::timeout` 取消的是等待，不是 blocking 线程；超时后 blocking 线程会自然跑完（`JoinHandle` 被丢弃，结果不再被使用），因此**不要**在超时分支里 `abort` 或等待其结束。
   - `spawn_blocking` 闭包返回 `Option<ParsedImage>`（文件打不开 → `None`）；`JoinError`（panic）与 `timeout` 都走 `ParsedImage::default()`。
   - `BufReader::with_capacity(64 * 1024, file)`：库对 PNG/WebP 顺序读 chunk、对 HEIC 随机 seek，64KB 缓冲足够。
   - `parse_container_exif` 只对 `png|webp|heic|heif|avif` 进 `spawn_blocking`；`jpg/jpeg/tif/tiff` 同步在内存 Cursor 上跑（亚毫秒级，无需线程池）。
   - 日志字段：`ext`、`ms`（整数）、`outcome`（`"ok"` 当 `!parsed.is_empty()`，否则 `"empty"` / `"timeout"` / `"err"`）。

### 5.5 测试与验收

新增单测（`photo/exif.rs` 的 `#[cfg(test)]`，fixtures 放 `Rust/crates/colanas-domains/tests/fixtures/exif/`，单文件控制在 几十 KB 内，总计 < 200KB）：

1. **JPEG 金标准对照**：用一小一大端 TIFF 的 EXIF 样本各一（手写构造或真实照片裁剪），断言 `taken_at / latitude / longitude / camera / make / lens / software / orientation / iso / f_number / exposure_time / focal_length` 与旧实现一致（其中 `ISO=0`、`FNumber=0/1`、`ExposureTime=1/0` 期望为 `None`）。实现期把旧 `parse_jpeg` 临时保留在测试里做 A/B，通过后删除。
2. **回退**：无 EXIF 的 JPEG + 文件名带日期 → `taken_at = parse_file_name_date`；文件名无日期 → `None`（由 `flush_batch` 回落 mtime）。
3. **坏日期**：`1899:01:01 ...`、`2082:...`、13 月、2 月 30 日 → 被 `valid_date` 拒绝并回退。
4. **OffsetTime**：`DateTimeOriginal=2024:01:02 12:00:00` + `OffsetTimeOriginal=+09:00` → epoch 等于 `2024-01-02T03:00:00Z`（与 `local_epoch` 无偏移路径区分清晰）；非法偏移字符串 → 按无偏移处理。
5. **GPS 边界**：南纬/西经取负、度分秒换算（如 31°14' 与 121°28' 的已知值）、0/0 丢弃、超 ±90/±180 丢弃、ref 缺失按正处理。
6. **PNG eXIf**：拍摄时间/相机解析；无 eXIf 的 PNG 仍只回 IHDR 尺寸。
7. **WebP EXIF chunk**：时间/相机解析（含 EXIF chunk 在文件后半段的用例）。
8. **HEIC**：真实最小 HEIC（含 EXIF，几十 KB）→ 拍摄时间/GPS 解析；解析后 `taken_at/latitude/longitude` 非空。
9. **恶意/损坏样本**：深度嵌套 IFD、超大 count、截断文件、HEIF `iloc` 多 extent → 不 panic；文件路径用例在超时预算（1.5s + 余量）内返回默认或部分结果。
10. **非 EXIF 回归**：动态照片（MotionPhoto / MicroVideoOffset / mpvd / 末尾 ftyp）、配对视频、文件名日期、geohash 的既有测试保持全绿；现有 `extension_and_mime`、`filename_date_compact`、`geohash_known_vector` 不删。

集成验收（人工/脚本清单）：

- [ ] `cargo test -p colanas-domains photo::exif` 全绿；`cargo clippy -p colanas-domains` 无新增告警；`cargo fmt --check`。
- [ ] `cargo tree -p colanas-domains -i kamadak-exif` 只多出 `kamadak-exif` + `mutate_once`。
- [ ] 起服务扫描测试相册（含 HEIC/WebP/PNG/JPEG/动态照片/配对视频）：`photo_items` 中 HEIC 行 `taken_at`、`latitude/longitude`、`geohash*`、`camera` 有值，`media_ver=4`；再扫一次全部 `skipped`；`GET /api/v1/photo/exif?id=<heic>` 返回非空 `takenAt/camera`。
- [ ] 200 张真实照片新旧实现对照（临时脚本）：差异仅为预期补充（例如 OffsetTime 生效、HEIC 从无到有），没有 JPEG 回退。
- [ ] SBOM / third-party-licenses 已更新且 `docs/sbom` 校验通过（若项目有校验脚本）。

性能基准方法（一次性脚本，不入库）：

1. 用 `std::time::Instant` 分别计时新旧 `read_image_meta`（旧版从 git stash/上一提交单独编译一个对照 bin）：样本 = 本机相册随机 200 张 JPEG + 20 张 HEIC/WebP/PNG（如无 HEIC 可用 fixtures 循环 200 次近似）。
2. 输出 P50/P99/总耗时与读盘字节数（Windows 可用 `Get-Counter '\Process(*)\IO Read Bytes/sec'` 粗测，或直接用代码统计 `File::read` 封装）。
3. 通过口径：JPEG 总耗时增量 ≤ 10%、单张额外 CPU < 1ms；HEIC P50 < 20ms、P99 < 200ms；JPEG 读盘字节数与旧版一致（256KB 头；>3MB 时 4MB 尾部检测照旧）。

### 5.6 实施拆分（给 writing-plans 用）

| 步骤 | 内容 | 产出 |
|---|---|---|
| T1 | 加依赖：workspace + `colanas-domains/Cargo.toml`；`cargo build -p colanas-domains` | Cargo.lock 更新，编译通过 |
| T2 | 新增 `parse_exif_from_reader` + 字段映射 helper（ascii/rational/uint/gps/taken_at/offset） | 单测 1~5、3 通过 |
| T3 | 新增 `parse_container_exif` + `spawn_blocking` + timeout；`read_image_meta` 接线；保留 `jpeg_dimensions`/`png_dimensions`；删除手写 TIFF 解析 | 编译通过，旧测试全绿 |
| T4 | 补 fixtures 与单测 6~10（PNG/WebP/HEIC/恶意/回归） | `cargo test` 全绿 |
| T5 | `MEDIA_VER` 3→4；集成验收（HEIC 测试相册扫描 + 再扫 skipped + `/photo/exif`） | 验收清单通过 |
| T6 | 更新 SBOM / third-party-licenses；release notes 草稿 | 合规项完成 |

估算：约 1~1.5 人日（不含等待评审）。

### 5.7 发布与回滚

- 服务端常规小版本发布（行为增强，无 API breaking change）。
- Release notes 写明：支持 HEIC/WebP/PNG/AVIF 照片 EXIF；升级后首次扫描会重新解析媒体元数据（可能多花一点时间，属正常）。
- 回滚：代码回退即可；`media_ver=4` 的记录在旧代码下满足 `>= 3`，不会重复重扫，无数据副作用。

上线检查单：

- [ ] CI 通过：`cargo test -p colanas-domains`、`cargo clippy -p colanas-domains`、`cargo fmt --check`。
- [ ] `cargo tree -p colanas-domains -i kamadak-exif` 仅 `kamadak-exif` + `mutate_once`。
- [ ] `docs/sbom/sbom.cdx.json` JSON 合法且含两条新组件；`third-party-licenses.md` 含 BSD-2-Clause 文本。
- [ ] 发布包体积对比：增量 ≤ 300KB（预期 ~几十 KB）。
- [ ] 灰度机扫描一个真实相册后：日志无 panic，`media_ver` 全为 4，HEIC 行 `taken_at/latitude/camera` 非空。

## 6. 优化项（按优先级，一期外可另排）

| 编号 | 内容 | 收益 | 成本 |
|---|---|---|---|
| O1（含在中） | 上述 5.1–5.7 | HEIC/WebP/PNG/AVIF/TIFF EXIF 补齐；手写代码减约 450 行 | 中 |
| O2（二期，已实现 2026-12-30） | 补 HEIC/WebP/AVIF/TIFF 像素宽高：引零依赖 `imagesize 0.15.0`（MIT，无运行时依赖），优先用已入内存的 256KB 头部缓冲解析（`imagesize::blob_size`），头部不够时 `spawn_blocking` + 1.5s 超时按文件兜底（`imagesize::size`） | 相册网格比例/竖拍判断更准 | 小 |
| O3 | 把 `video/scan_engine.rs` 里的重复 JPEG/TIFF 日期解析收敛到共享 helper（或同样改用 kamadak-exif） | 消除双实现，行为一致 | 中 |
| O4 | 属性面板新增字段：35mm 等效焦距、镜头厂商、GPS 海拔、曝光格式化 | 属性面板更完整 | 需客户端配合 |
| O5 | 扫描统计里增加“库解析成功/回退/超时”计数日志 | 可观测性，方便排查某台机器解析失败 | 小 |

## 7. 风险与缓解

| 风险 | 缓解 |
|---|---|
| 字段与旧实现有细微差异（日期、字符串尾部空格/NUL、GPS 精度） | §5.5 第 1 条金标准对照 + 单测；统一 trim 规则；差异仅允许“变好” |
| 恶意 EXIF 拖慢解析 | §5.4：内存 Cursor 限长 + `spawn_blocking` + 1.5s timeout + 失败降级 + 并发上限 |
| HEIC/WebP 读取需 seek，可能读更多磁盘 | 只在 `ext` 命中时走文件读取；库按 chunk 读，不整文件读入；用性能目标验收 |
| 库单一维护者、后续停更 | 版本锁 0.6.x；调用收敛到单个函数，必要时回退手写/换库 |
| 新增依赖合规 | Cargo.lock + SBOM + third-party-licenses.md 同步 BSD-2-Clause |
| 重扫让用户觉得“升级后卡了一下” | Release notes 说明；成本分钟级；可在低峰触发扫描 |
| TIFF 只喂 256KB 头部，IFD 偏移超出头部的极端 TIFF 会解析失败 | TIFF 罕见且 IFD0 规范上在文件开头；失败即降级无 EXIF，不影响其它格式 |
| PNG/WebP/HEIC 新增读盘，超大 PNG/WebP 让库顺序扫描到 EXIF chunk | 库按 chunk 顺序读并在找到 EXIF 后停止；单文件耗时由 1.5s 超时封顶；实测按 §5.5 性能基准验收 |
| `read_from_container` 对 TIFF 会 `read_to_end` 整文件 | 仅对 TIFF 传 256KB 内存 Cursor，绝不传 File |
| `ISO=0` 等数值语义与旧实现不同（旧实现保留 0） | 统一按无效 → `None` 并在金标准测试中写死；属预期修正，在 PR 说明 |

## 8. 已确认结论（原待确认项）

1. **MEDIA_VER 3→4 触发一次全库重扫：已接受**（2026-12-30 用户确认）。
2. **O2（补 HEIC/WebP 宽高）放二期：已确认**（2026-12-30 用户确认，不在一期引入 `imagesize`）。

本文档的构建者决定（可推翻）：只引 `kamadak-exif` 不引 `image`；JPEG/TIFF 用内存 Cursor，PNG/WebP/HEIC 用 `spawn_blocking` + File + 1.5s 超时；EXIF 有 OffsetTime 时按真实 UTC 换算、无偏移沿用 `local_epoch`；不改 API 字段；TS legacy 不动；重扫失败不影响已有数据。

## 9. 修订记录

- v1（2026-12-30）：初版方案、现状调研、字段映射、测试与风险。
- v2（2026-12-30）：补充“为什么不用 image”的量化理由；细化 kamadak-exif 调用骨架、字段取值与 OffsetTime 时区换算；补充 `spawn_blocking` 伪代码、`MEDIA_VER` 重扫机制与 `flush_batch` 关联、实施拆分（T1–T6）、验收清单与可观测性。
- v3（2026-12-30）：用户批准；落实 MEDIA_VER 重扫、O2 二期；实施计划见 `docs/superpowers/plans/2026-12-30-photo-exif-kamadak-exif.md`。
- v4（2026-12-30）：二次细化：新增 §5.2.1 目标流程、§5.2.2 kamadak-exif 内部行为核对（TIFF 会 read_to_end 只能喂内存、WebP EXIF 负载为裸 TIFF、HEIC 需 Seek）、§5.2.3 函数增删清单、§5.2.4 字段边界细节（ISO=0、半对 GPS、LensMake 回退）；补充 §5.4 超时实现注意、§5.5 性能基准方法、§5.7 上线检查单与 4 条新风险。
- v5（2026-12-30）：二期 O2 落地：新增 `imagesize 0.15.0`（MIT，零运行时依赖）补 HEIC/HEIF/AVIF/WebP/TIFF 宽高（头部缓冲优先、文件兜底）；SBOM 873 组件；新增 4 个单测（webp/heic/tiff 尺寸 + 文件兜底）。