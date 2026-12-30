# 照片 EXIF 解析切换 kamadak-exif 实现计划

> **面向 AI 代理的工作者：** 必需子技能：使用 subagent-driven-development（推荐）或 executing-plans 逐任务实现此计划。步骤使用复选框（`- [ ]`）语法来跟踪进度。

**目标：** 用 `kamadak-exif 0.6.2` 替换 Rust 服务端照片 EXIF 手写解析，补齐 JPEG/PNG/WebP/HEIC/AVIF/TIFF 的 EXIF 读取，同时保留全部非 EXIF 逻辑、性能与安全兜底。

**架构：** 在 `photo/exif.rs` 内用 `parse_exif_from_reader`（内存 Cursor）和 `parse_container_exif`（JPEG/TIFF 走已读入头部缓冲；PNG/WebP/HEIC 走 `spawn_blocking` + 文件 + 1.5s 超时）替换原 `parse_jpeg`/`parse_png` 的 EXIF 部分；宽高继续由 JPEG SOF / PNG IHDR 提供；`MEDIA_VER` 3→4 触发老库重扫。

**技术栈：** Rust（edition 2024，rust-version 1.101）、`kamadak-exif = "0.6.2"`（唯一新增直接依赖，传递依赖 `mutate_once`）、tokio、`colanas-domains` crate 内测试。

**规格：** `docs/superpowers/specs/2026-12-30-photo-exif-kamadak-design.md`

## 全局约束

- 只新增 `kamadak-exif = "0.6.2"`（写在 `Rust/Cargo.toml` 的 `[workspace.dependencies]`，由 `colanas-domains` 引用），禁止引入 `image`、`imagesize`（imagesize 属二期 O2）。
- 不改 `ImageMeta` 字段、不改 `GET /api/v1/photo/exif` 响应字段、不改 TS legacy（`src/modules/photo/exif.ts`）。
- 保留全部非 EXIF 逻辑：`parse_file_name_date`、`detect_embedded_video`、`detect_trailing_jpeg_mp4`、`scan_ftyp`、`find_mpvd_box`、`has_live_hint`、`read_video_meta`、`build_pair_index`、`read_media_meta`、`geohash_encode`。
- JPEG/TIFF 解析只用已读入内存缓冲（JPEG 256KB 头或 4MB `jb`；TIFF 头部缓冲），不额外读盘；PNG/WebP/HEIC/HEIF/AVIF 解析必须在 `tokio::task::spawn_blocking` 中做，并受 `EXIF_PARSE_TIMEOUT = Duration::from_millis(1500)` 超时限制。
- 任何解析错误/超时/panic 都返回 `ParsedImage::default()`，不向上传播错误、不 panic。
- `MEDIA_VER` 从 `3` 改为 `4`。
- 工作区有其它未提交改动：每个任务的 Commit 步骤只 `git add` 该任务列出的文件，禁止 `git add -A` / `git add .`。
- 文本规则：ASCII 字段去尾部 `\0` 和空白后为空则 `None`；数值非有限、0 分母、FNumber/ExposureTime/FocalLength ≤ 0、Orientation 不在 1..=8、日期不在 `valid_date` 范围，一律 `None`。

## 审查重点（Review Focus）

1. **截断/损坏 EXIF 的 JPEG**（半下载、截图工具拼坏 APP1）→ 不 panic、不卡扫描，降级为“无 EXIF”并回退文件名日期/mtime。→ 任务 4 `malformed_tiff_never_panics`、`parse_container_exif_missing_file_default`。
2. **EXIF 写了 GPS=0,0 或越界坐标的照片**（很多安卓/修图软件）→ 不落错误坐标、不打错地图点。→ 任务 1 `exif_rejects_zero_gps_and_out_of_range`。
3. **跨时区拍摄且带 OffsetTimeOriginal 的照片** → `taken_at` 按真实 UTC 换算，时间线归月/归日正确；无偏移照片与旧实现逐秒一致。→ 任务 1 `exif_taken_at_uses_offset_time_when_present`、`exif_taken_at_without_offset_matches_local_epoch`。
4. **动态照片/实况照片/配对视频**（MotionPhoto、Apple live pair）→ 重构后检测与配对逻辑不被破坏。→ 任务 2 `motion_photo_detection_still_works_after_refactor`、`read_image_meta_jpeg_parses_exif_and_dims`。
5. **恶意/异常 HEIC 造成解析耗时失控**（iloc extent 扇出）→ 1.5s 超时内降级返回，不拖死扫描 worker。→ 任务 4 `parse_container_exif_bounded_time`。

---

## 文件结构

- 修改：`Rust/Cargo.toml` — 新增 `[workspace.dependencies] kamadak-exif = "0.6.2"`。
- 修改：`Rust/crates/colanas-domains/Cargo.toml` — `kamadak-exif = { workspace = true }`。
- 修改：`Rust/crates/colanas-domains/src/photo/exif.rs` — 全部实现与单测都在此文件内（不新增源文件）。
- 创建：`Rust/crates/colanas-domains/tests/fixtures/exif/sample_heic.heic` — 一份 ≤50KB 的真实 HEIC 样本（含 EXIF 时间与 GPS，可来自 iPhone 或 kamadak-exif 仓库 tests 目录，注明来源）；其它格式样本由测试内 helper 现造，不落盘。
- 修改：`docs/sbom/sbom.cdx.json`、`docs/sbom/third-party-licenses.md` — 补录 BSD-2-Clause 依赖。

各文件职责：`exif.rs` 保持单文件（现状即如此，遵循现有模式）：尺寸解析（`jpeg_dimensions`/`png_dimensions`）→ EXIF 解析（`parse_exif_from_reader`）→ 容器分派（`parse_container_exif`）→ 对外（`read_image_meta` / `read_media_meta`）。

---

### 任务 1：引入 kamadak-exif 并实现 `parse_exif_from_reader` 字段映射

**文件：**
- 修改：`Rust/Cargo.toml`（`[workspace.dependencies]`）
- 修改：`Rust/crates/colanas-domains/Cargo.toml`（`[dependencies]`）
- 测试：`Rust/crates/colanas-domains/src/photo/exif.rs` 的 `#[cfg(test)] mod tests`

**接口（本任务实现，后续任务引用）：**
- `fn parse_exif_from_reader<R: std::io::BufRead + std::io::Seek>(r: &mut R) -> ParsedImage`
- `fn parse_exif_date_parts(text: &str) -> Option<(i64, i64, i64, i64, i64, i64)>`（拆分自现有 `parse_exif_date`，校验规则同 `valid_date`；`parse_exif_date` 保留并改为调用它 + `local_epoch`）
- `fn parse_offset_time(text: &str) -> Option<i64>`（解析 `±HH:MM` 为秒，`+09:00 → 32400`；非法返回 `None`）
- 测试 helper（仅 `#[cfg(test)]`）：`struct TiffBuilder`，`new(le: bool)`，`ifd0(tag: u16, ty: u16, count: u32, data: &[u8])`、`exif(tag, ty, count, data)`、`gps(tag, ty, count, data)`，`build() -> Vec<u8>`（自动写 `0x8769`/`0x8825` 指针、追加超 4 字节的值区、保持偏移相对 TIFF 起点）；`fn jpeg_with_exif(tiff: &[u8]) -> Vec<u8>`（SOI + APP1 `Exif\0\0`+tiff + SOF0 1080×1920 + EOI）。

- [ ] **步骤 1：编写失败的测试**

在 `mod tests` 中加入以下测试（断言值写死，不要改）：

```rust
#[test]
fn exif_maps_camera_fields_le_and_be() {
    // 两种字节序各构造一份：Make="Apple", Model="iPhone 15 Pro", Software="17.5.1",
    // Orientation=6(SHORT), ISO=100(SHORT,0x8827), LensModel="iPhone 15 Pro back triple camera",
    // FNumber=178/100, ExposureTime=1/120, FocalLength=6765/1000, DateTimeOriginal="2024:01:02 12:00:00"
    let m = parse_exif_from_reader(&mut std::io::Cursor::new(jpeg_with_exif(&tiff)));
    assert_eq!(m.camera.as_deref(), Some("iPhone 15 Pro"));
    assert_eq!(m.make.as_deref(), Some("Apple"));
    assert_eq!(m.software.as_deref(), Some("17.5.1"));
    assert_eq!(m.lens.as_deref(), Some("iPhone 15 Pro back triple camera"));
    assert_eq!(m.orientation, Some(6));
    assert_eq!(m.iso, Some(100));
    assert!((m.f_number.unwrap() - 1.78).abs() < 1e-9);
    assert!((m.exposure_time.unwrap() - 1.0 / 120.0).abs() < 1e-9);
    assert!((m.focal_length.unwrap() - 6.765).abs() < 1e-9);
}
```

（`exif_maps_camera_fields_le_and_be` 把上面的断言体循环跑 `TiffBuilder::new(true)` 和 `TiffBuilder::new(false)` 两次。）

```rust
#[test]
fn exif_ascii_trims_nul_and_blank() {
    // Model = b"Pixel 8 \0", Software = b"   \0", LensModel = b"\0"
    // 断言 camera == Some("Pixel 8")，software == None，lens == None
}

#[test]
fn exif_maps_gps_and_negative_ref() {
    // GPSLatitude=[31/1,14/1,15/1] ref="N"; GPSLongitude=[121/1,28/1,30/1] ref="W"
    // lat == 31.0 + 14.0/60.0 + 15.0/3600.0；lng == -(121.0 + 28.0/60.0 + 30.0/3600.0)（误差 < 1e-6）
}

#[test]
fn exif_rejects_zero_gps_and_out_of_range() {
    // (0,0) → latitude/longitude 都为 None；lat=91° 或 lng=181° → 对应字段 None（合法的一个仍保留或同时校验后都 None，二选一但测试写死为：两者任一越界 → 经纬度都 None）
}

#[test]
fn exif_taken_at_uses_offset_time_when_present() {
    // DateTimeOriginal="2024:01:02 12:00:00" + OffsetTimeOriginal="+09:00"
    // 断言 taken_at == Some(civil_to_days(2024,1,2)*86400 + 3*3600)
}

#[test]
fn exif_taken_at_without_offset_matches_local_epoch() {
    // DateTimeOriginal="2024:01:02 12:00:00"，无 OffsetTime*
    // 断言 taken_at == Some(local_epoch(2024,1,2,12,0,0))
}

#[test]
fn exif_bad_date_rejected() {
    // DateTimeOriginal="1899:01:01 00:00:00" → taken_at None；
    // "2024:13:01 00:00:00" → None；"2024:02:30 00:00:00" → None
}

#[test]
fn exif_iso_zero_becomes_none() {
    // ISO=0(SHORT) → iso == None；FNumber=0/1、ExposureTime=1/0 → 都为 None
}
```

- [ ] **步骤 2：运行测试验证失败**

运行：`cargo test -p colanas-domains --manifest-path Rust/Cargo.toml exif_ -- --nocapture`
预期：编译失败（`parse_exif_from_reader` / `TiffBuilder` 未定义）。

- [ ] **步骤 3：实现**

1. `Rust/Cargo.toml` 的 `[workspace.dependencies]` 增加 `kamadak-exif = "0.6.2"`；`Rust/crates/colanas-domains/Cargo.toml` 的 `[dependencies]` 增加 `kamadak-exif = { workspace = true }`。
2. 在 `exif.rs` 中实现 `parse_exif_from_reader`：`exif::Reader::new().continue_on_error(true).read_from_container(r)`；`Err(e)` 时 `e.distill_partial_result(|_| {})`，仍失败返回 `ParsedImage::default()`。字段映射按规格 §5.2 表格：`DateTimeOriginal→DateTimeDigitized→DateTime` 三段回退 + `OffsetTimeOriginal→OffsetTime`；GPS 用 `GPSLatitude/GPSLongitude` + `…Ref`；`Model/Make/LensModel(回退 LensMake)/Software/Orientation/PhotographicSensitivity/FNumber/ExposureTime/FocalLength`。若 `Tag::PhotographicSensitivity` 在当前 crate 版本名称不同，以 `cargo doc -p kamadak-exif --no-deps` 的 `Tag` 列表中 0x8827 对应项为准。
3. `parse_exif_date_parts` 从 `parse_exif_date` 中抽出（保持 `parse_exif_date` 行为不变、原测试不变）；新增 `parse_offset_time`。
4. 在 `mod tests` 中实现 `TiffBuilder` 与 `jpeg_with_exif` helper。

- [ ] **步骤 4：运行测试验证通过**

运行：`cargo test -p colanas-domains --manifest-path Rust/Cargo.toml exif_`
预期：8 个新测试 PASS；原有 `geohash_known_vector`、`filename_date_compact`、`extension_and_mime` 仍 PASS。

- [ ] **步骤 5：Commit**

```powershell
git add Rust/Cargo.toml Rust/Cargo.lock Rust/crates/colanas-domains/Cargo.toml Rust/crates/colanas-domains/src/photo/exif.rs
git commit -m "feat(photo): add kamadak-exif reader and field mapping"
```

---

### 任务 2：接入 `parse_container_exif` 并改造 `read_image_meta`

**文件：**
- 修改：`Rust/crates/colanas-domains/src/photo/exif.rs`

**接口（本任务实现）：**
- `fn jpeg_dimensions(head: &[u8]) -> (Option<i64>, Option<i64>)`（仅保留原 `parse_jpeg` 的 SOF 扫描，遇 `0xDA` 停）
- `fn png_dimensions(head: &[u8]) -> (Option<i64>, Option<i64>)`（仅保留原 `parse_png` 的 IHDR 读取）
- `async fn parse_container_exif(path: &str, ext: &str, head: &[u8], jb: Option<&[u8]>) -> ParsedImage`
  - `jpg|jpeg` → `Cursor::new(jb.unwrap_or(head))`；`tif|tiff` → `Cursor::new(head)`（库对 TIFF 会 `read_to_end`，只能喂 256KB 内存缓冲，禁止传 File）；`png|webp|heic|heif|avif` → `tokio::time::timeout(Duration::from_millis(1500), tokio::task::spawn_blocking(move || { let f = File::open(&p).ok()?; let mut br = BufReader::with_capacity(64*1024, f); Some(parse_exif_from_reader(&mut br)) }))`；其它扩展名/错误/超时 → `ParsedImage::default()`。
- 删除：`tiff_view`、`ascii_value`、`section`、`rational_at`、`dms_to_deg`、`read_tiff_gps`、`ifd_entries`、`read_tiff_date`、`read_tiff_ascii`、`tiff_short`、`tiff_rational`、`read_tiff_details`、`be_u32_le`、旧 `parse_jpeg`、旧 `parse_png`。

- [ ] **步骤 1：编写失败的测试**

```rust
#[test]
fn jpeg_and_png_dimensions_read_from_headers() {
    // jpeg_with_exif(&tiff) 的 SOF0 已写 1080x1920 → jpeg_dimensions 返回 (Some(1920), Some(1080))（宽=1920,高=1080，按 SOF 布局）
    // png_with_exif(&tiff) 的 IHDR 写 800x600 → png_dimensions 返回 (Some(800), Some(600))
}

#[tokio::test]
async fn read_image_meta_jpeg_parses_exif_and_dims() {
    // 把 jpeg_with_exif(&tiff) 写到 temp_dir 的唯一文件名，await read_image_meta(path, None)
    // 断言 width/height 为 SOF 值、camera == Some("iPhone 15 Pro")、taken_at.is_some()、mime == "image/jpeg"
    // 结束后删除临时文件
}

#[tokio::test]
async fn read_image_meta_jpeg_falls_back_to_filename_date() {
    // 无 EXIF 的最小 JPEG，文件名 IMG_20240102_123456.jpg
    // 断言 taken_at == Some(local_epoch(2024,1,2,12,34,56))
}

#[test]
fn motion_photo_detection_still_works_after_refactor() {
    let mut head = vec![0u8; 64];
    head.extend_from_slice(b"GCamera:MicroVideoOffset=\"1000\"");
    assert_eq!(detect_embedded_video(&head, 5000, None, "jpg"), Some((4000, 1000, "google".into())));
}
```

- [ ] **步骤 2：运行测试验证失败**

运行：`cargo test -p colanas-domains --manifest-path Rust/Cargo.toml photo::exif`
预期：编译失败（`jpeg_dimensions`/`png_dimensions` 未定义）。

- [ ] **步骤 3：实现**

1. 新增 `jpeg_dimensions`、`png_dimensions`、`parse_container_exif`。
2. `read_image_meta`：把 `if is_jpeg { parse_jpeg(&head) } else if is_png { parse_png(&head) } else { default }` 改为先算 `(width, height)`（`is_jpeg` → `jpeg_dimensions(&head)`，`is_png` → `png_dimensions(&head)`，否则 `(None, None)`），再 `let parsed = parse_container_exif(file, &ext, &head, jb.as_deref()).await;`；把 `jb`（现位于 async 块内部）提升为块外变量以便传入；组装 `ImageMeta` 时 `width/height` 用尺寸函数结果，其余 EXIF 字段来自 `parsed`，`taken_at = parsed.taken_at.or_else(|| parse_file_name_date(file))`；`live_*`/`detect_*`/`has_live_hint` 逻辑原样保留。
3. 删除接口列表中列出的手写 TIFF 函数与旧 `parse_jpeg`/`parse_png`。
4. 测试里补 `png_with_exif` helper（PNG 签名 + IHDR + `eXIf` chunk + IEND；CRC 用 `flate2::Crc`：`let mut c = flate2::Crc::new(); c.update(b"eXIf"); c.update(tiff); c.sum()` 按大端写入）。

- [ ] **步骤 4：运行测试验证通过**

运行：`cargo test -p colanas-domains --manifest-path Rust/Cargo.toml photo::exif`
预期：全部 PASS（含任务 1 的 7 个与任务 2 的 4 个）。

- [ ] **步骤 5：Commit**

```powershell
git add Rust/crates/colanas-domains/src/photo/exif.rs
git commit -m "refactor(photo): route container EXIF parsing through kamadak-exif"
```

---

### 任务 3：补齐 PNG / WebP / HEIC 容器解析测试与样本

**文件：**
- 创建：`Rust/crates/colanas-domains/tests/fixtures/exif/sample_heic.heic`（≤50KB 真实 HEIC，含 `DateTimeOriginal` 与 GPS；来源写进同目录 `SOURCE.txt` 一行）
- 修改：`Rust/crates/colanas-domains/src/photo/exif.rs`（仅测试与必要修正）

**接口（复用任务 2）：** `parse_container_exif(path, ext, head, None)`、`png_with_exif(&tiff)`。

- [ ] **步骤 1：编写失败的测试**

```rust
#[tokio::test]
async fn parse_container_exif_png_and_webp_via_file() {
    // webp_with_exif(&tiff) = b"RIFF" + (len as u32 LE) + b"WEBP" + b"EXIF" + (tiff.len() as u32 LE) + tiff（payload 为裸 TIFF，无 Exif 前缀）
    // 把 png_with_exif(&tiff)、webp_with_exif(&tiff) 分别写临时文件；
    // await parse_container_exif(path, "png", &[], None) / ext="webp" → camera == Some("iPhone 15 Pro") 且 taken_at.is_some()
}

#[tokio::test]
async fn parse_container_exif_heic_fixture_parsed() {
    let p = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/exif/sample_heic.heic");
    let m = parse_container_exif(p, "heic", &[], None).await;
    assert!(m.taken_at.is_some(), "HEIC 样本应解析出拍摄时间");
    // 若样本含 GPS（见 SOURCE.txt 标注）再断言 latitude/longitude 非空
}

#[tokio::test]
async fn parse_container_exif_unknown_ext_and_missing_file_default() {
    assert_eq!(parse_container_exif("Z:\\nope\\x.jpg", "jpg", b"", None).await.camera, None);
    assert_eq!(parse_container_exif("Z:\\nope\\x.heic", "heic", b"", None).await.taken_at, None);
    let m = parse_container_exif("x.bmp", "bmp", b"BM...", None).await;
    assert!(m.taken_at.is_none() && m.camera.is_none());
}
```

- [ ] **步骤 2：运行测试验证失败**

运行：`cargo test -p colanas-domains --manifest-path Rust/Cargo.toml container_exif`
预期：前两个 FAIL（无 fixture / 解析为空，或 `parse_container_exif` 对扩展名分派不完整），第三个视实现情况 FAIL 或 PASS；至少 `parse_container_exif_png_and_webp_via_file` 或 `parse_container_exif_heic_fixture_parsed` 必须 FAIL 才是有效的红灯。

- [ ] **步骤 3：实现/修样本**

放入 `sample_heic.heic` + `SOURCE.txt`；补 `webp_with_exif` helper；若 PNG eXIf / WebP / HEIC 解析因路径或扩展名分支失败，修 `parse_container_exif` 的分派（不要改库本身）。

- [ ] **步骤 4：运行测试验证通过**

运行：`cargo test -p colanas-domains --manifest-path Rust/Cargo.toml container_exif`
预期：3 个测试 PASS。

- [ ] **步骤 5：Commit**

```powershell
git add Rust/crates/colanas-domains/src/photo/exif.rs Rust/crates/colanas-domains/tests/fixtures/exif/
git commit -m "test(photo): add png/webp/heic exif fixtures and container dispatch tests"
```

---

### 任务 4：恶意样本兜底与超时防护

**文件：**
- 修改：`Rust/crates/colanas-domains/src/photo/exif.rs`

**接口：**
- `const EXIF_PARSE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(1500);`（`parse_container_exif` 使用它）
- `parse_container_exif` 中 `tracing::debug!(ext, ms = elapsed_ms, outcome = "ok"|"timeout"|"err", "exif parse")`（`outcome="ok"` 仅当返回非全空 `ParsedImage`；不引入新依赖）。

- [ ] **步骤 1：编写失败的测试**

```rust
#[test]
fn malformed_tiff_never_panics() {
    // 1) 截断 TIFF：b"II*\x00\x08\x00\x00\x00\x02\x00" → parse_exif_from_reader(&mut Cursor::new(wrap_in_jpeg)) 不 panic，字段为 None
    // 2) 超大 IFD count：IFD 计数写 0xFFFF 但无条目数据 → 不 panic，耗时 < 500ms
    // 3) 自引用嵌套：IFD0 的 0x8769 指向自身 → 不 panic，耗时 < 500ms
}

#[tokio::test]
async fn parse_container_exif_bounded_time() {
    // 构造一个 256KB 的伪 HEIC：b"....ftypheic" 头 + 随机字节
    // 断言 parse_container_exif(path, "heic", &[], None).await 在 3s 内返回，且不 panic（结果字段可全为空）
    // 断言 EXIF_PARSE_TIMEOUT == Duration::from_millis(1500)
}
```

- [ ] **步骤 2：运行测试验证失败**

运行：`cargo test -p colanas-domains --manifest-path Rust/Cargo.toml malformed -- --nocapture`
预期：编译失败（`EXIF_PARSE_TIMEOUT` 未定义）或 panic。

- [ ] **步骤 3：实现**

把 `parse_container_exif` 中的硬编码 1500ms 换成 `EXIF_PARSE_TIMEOUT`；`spawn_blocking` 用 `AssertUnwindSafe` 包住（或依赖 JoinError 捕获 panic）；超时/错误路径返回 `ParsedImage::default()`；加 `tracing::debug!` 日志（带 `std::time::Instant` 计时）；`ParsedImage` 加 `fn is_empty(&self) -> bool`（10 个 EXIF 字段与 width/height 全 None）。

- [ ] **步骤 4：运行测试验证通过**

运行：`cargo test -p colanas-domains --manifest-path Rust/Cargo.toml photo::exif`
预期：所有测试 PASS（含前序任务测试）。

- [ ] **步骤 5：Commit**

```powershell
git add Rust/crates/colanas-domains/src/photo/exif.rs
git commit -m "fix(photo): bound exif parsing time and degrade malformed input"
```

---

### 任务 5：`MEDIA_VER` 3→4 与扫描集成验收

**文件：**
- 修改：`Rust/crates/colanas-domains/src/photo/exif.rs`（常量与测试）

- [ ] **步骤 1：编写失败的测试**

```rust
#[test]
fn media_ver_bumped_for_exif_rescan() {
    assert_eq!(MEDIA_VER, 4);
}
```

- [ ] **步骤 2：运行测试验证失败**

运行：`cargo test -p colanas-domains --manifest-path Rust/Cargo.toml media_ver_bumped`
预期：FAIL（left: 3, right: 4）。

- [ ] **步骤 3：实现**

`pub const MEDIA_VER: i64 = 4;`

- [ ] **步骤 4：运行测试与构建验证**

运行：`cargo test -p colanas-domains --manifest-path Rust/Cargo.toml`；`cargo clippy -p colanas-domains --manifest-path Rust/Cargo.toml`；`cargo fmt --check --manifest-path Rust/Cargo.toml`
预期：全绿、无新增 clippy 告警。

手工验收（对照规格 §5.5 清单，由执行者在本机完成并在 PR 描述里勾选）：
- 起服务扫描含 HEIC/WebP/PNG/JPEG 的测试相册 → `photo_items` 中 HEIC 行 `taken_at`/`latitude`/`longitude`/`geohash*`/`camera` 非空、`media_ver=4`；再扫一次全部 `skipped`。
- `GET /api/v1/photo/exif?id=<heic 的 id>` 返回非空 `takenAt`、`camera`。
- 200 张真实 JPEG 新旧对照（临时脚本，不入库）：无 JPEG 字段回退。

- [ ] **步骤 5：Commit**

```powershell
git add Rust/crates/colanas-domains/src/photo/exif.rs
git commit -m "chore(photo): bump MEDIA_VER to 4 for exif rescan"
```

---

### 任务 6：SBOM、第三方许可与发布说明

**文件：**
- 修改：`docs/sbom/sbom.cdx.json`
- 修改：`docs/sbom/third-party-licenses.md`
- 修改：`docs/superpowers/specs/2026-12-30-photo-exif-kamadak-design.md`（仅在 §5.5 勾选结果需要更新时）

- [ ] **步骤 1：校验 JSON 与补录前检查**

运行：`Get-Content docs/sbom/sbom.cdx.json -Raw | ConvertFrom-Json | Out-Null`（PowerShell）；查看现有 `cargo` 组件条目的字段模板。
预期：JSON 解析成功（退出码 0）。

- [ ] **步骤 2：更新两个文件**

`sbom.cdx.json` 的 `components` 增加两条 `"type": "library"`、`name: "kamadak-exif"`、`version: "0.6.2"`、`purl: "pkg:cargo/kamadak-exif@0.6.2"`、`licenses: [{ "license": { "id": "BSD-2-Clause" } }]` 与 `"mutate_once"`（`0.1.x`，取 `Cargo.lock` 实际版本，同样 BSD-2-Clause）；`third-party-licenses.md` 增加 BSD-2-Clause 文本与两条版权行（从 `~/.cargo/registry/src/*/kamadak-exif-0.6.2/LICENSE` 与 `mutate_once-*/LICENSE*` 原文复制）。

- [ ] **步骤 3：验证**

运行：`Get-Content docs/sbom/sbom.cdx.json -Raw | ConvertFrom-Json | Out-Null`；`Select-String -Path docs/sbom/third-party-licenses.md -Pattern 'kamadak-exif','mutate_once'`
预期：JSON 校验通过；许可清单能检索到两条。

- [ ] **步骤 4：Commit**

```powershell
git add docs/sbom/sbom.cdx.json docs/sbom/third-party-licenses.md
git commit -m "docs: record kamadak-exif BSD-2-Clause dependency in sbom and licenses"
```

---

## 完成标准（对应规格验收）

- [ ] `cargo test -p colanas-domains` 全绿；`cargo clippy -p colanas-domains` 无新增告警；`cargo fmt --check` 通过。
- [ ] `cargo tree -p colanas-domains -i kamadak-exif --manifest-path Rust/Cargo.toml` 仅显示 `kamadak-exif` 与 `mutate_once`。
- [ ] 规格 §5.5 集成验收清单全部勾选。
- [ ] 6 个任务各自 Commit 完成，工作区其它未提交改动未被卷入。