//! colanas-media 集成测试：用本机 ffmpeg 真实执行 thumb / trickplay / transcode / hls /
//! subtitleTracks / extractSubtitle / encode / cancel / bench，对照 media-smoke.js 的断言。

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use colanas_media::process::{executable_exists, find_ffmpeg};
use colanas_media::{
    BenchParams, CancelParams, EncodeParams, EncodeProgressData, HlsParams, MediaEngine,
    SubtitleTracksParams, ThumbParams, TranscodeParams, TrickplayParams,
};
use serde_json::Value;

static DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(tag: &str) -> Result<Self, String> {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!(
            "colanas-media-it-{tag}-{}-{n}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&p).map_err(|e| e.to_string())?;
        Ok(TmpDir(p))
    }
    fn s(&self, name: &str) -> String {
        self.0.join(name).to_string_lossy().to_string()
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn ffmpeg_run(ff: &str, args: &[&str]) -> Result<(), String> {
    let out = Command::new(ff)
        .args(args)
        .output()
        .map_err(|e| format!("spawn ffmpeg: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "ffmpeg {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(())
}

fn make_sample(ff: &str, dir: &TmpDir) -> Result<(String, String), String> {
    let mp4 = dir.s("sample.mp4");
    ffmpeg_run(
        ff,
        &[
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=24:duration=4",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=4",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "24",
            "-keyint_min",
            "24",
            "-sc_threshold",
            "0",
            "-c:a",
            "aac",
            "-b:a",
            "64k",
            "-shortest",
            &mp4,
        ],
    )?;
    let srt = dir.s("sample.srt");
    std::fs::write(
        &srt,
        "1\n00:00:00,500 --> 00:00:01,500\n你好 ColaNasOs\n\n2\n00:00:02,000 --> 00:00:03,000\nsecond line\n",
    )
    .map_err(|e| e.to_string())?;
    let with_sub = dir.s("sample_sub.mp4");
    ffmpeg_run(
        ff,
        &[
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-i",
            &mp4,
            "-i",
            &srt,
            "-map",
            "0:v",
            "-map",
            "0:a",
            "-map",
            "1:0",
            "-c:v",
            "copy",
            "-c:a",
            "copy",
            "-c:s",
            "mov_text",
            "-metadata:s:s:0",
            "language=chi",
            &with_sub,
        ],
    )?;
    Ok((mp4, with_sub))
}

fn engine_or_skip() -> Option<(MediaEngine, String)> {
    let ff = find_ffmpeg();
    if !executable_exists(&ff) {
        eprintln!("SKIP: ffmpeg not found ({ff})");
        return None;
    }
    Some((MediaEngine::with_ffmpeg(ff.clone()), ff))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thumb_bench_and_errors() {
    let Some((engine, ff)) = engine_or_skip() else {
        return;
    };
    let dir = TmpDir::new("thumb").unwrap();
    let (mp4, _) = make_sample(&ff, &dir).unwrap();
    assert!(engine.available());

    // invoke 兼容入口：ping / 未知方法 / stats
    assert_eq!(
        engine.invoke("ping", Value::Null).await.unwrap(),
        Value::String("pong".into())
    );
    let err = engine.invoke("nope", Value::Null).await.unwrap_err();
    assert_eq!(err.code, "E_METHOD");
    let st = engine.stats().await;
    assert_eq!(st["concurrency"], 4);
    assert_eq!(st["thumbs"], 0);
    assert_eq!(st["gpuDecode"]["sourceCache"], 0);
    assert!(st["gpuDecode"]["platform"].is_string());

    // 缺参 / 缺文件错误码
    let e = engine
        .thumb(ThumbParams {
            src: String::new(),
            dst: dir.s("x.jpg"),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(e.code, "E_PARAM");
    assert_eq!(e.message, "src/dst required");
    let missing = dir.s("missing.mp4");
    let e = engine
        .thumb(ThumbParams {
            src: missing.clone(),
            dst: dir.s("x.jpg"),
            ..Default::default()
        })
        .await
        .unwrap_err();
    // 与 TS 一致：thumb 不预检 src，三次尝试都失败后返回 E_FFMPEG
    assert_eq!(e.code, "E_FFMPEG");
    assert!(e.message.starts_with("thumb failed after 3 attempts"));

    // 单图 thumb（at > 0）
    let dst = dir.s("t1.jpg");
    let r = engine
        .thumb(ThumbParams {
            src: mp4.clone(),
            dst: dst.clone(),
            size: Some(256.0),
            quality: None,
            at: Some(1.5),
        })
        .await
        .unwrap();
    assert_eq!(r.dst, dst);
    assert_eq!(r.attempt, 0);
    assert!(r.ms >= 0.0);
    let len = std::fs::metadata(&dst).unwrap().len();
    assert!(len > 0, "thumb file empty");

    // invoke("thumb") 走同一实现
    let dst2 = dir.s("t2.jpg");
    let v = engine
        .invoke(
            "thumb",
            serde_json::json!({"src": mp4, "dst": dst2, "size": 128}),
        )
        .await
        .unwrap();
    assert_eq!(v["dst"], Value::String(dst2.clone()));
    assert_eq!(v["attempt"], 0);

    // bench 并发基准（小 count，500 张基准见 ignored 测试）
    let bdir = dir.s("bench");
    let b = engine
        .bench(BenchParams {
            src: mp4.clone(),
            dir: bdir.clone(),
            count: Some(8.0),
            size: Some(128.0),
        })
        .await
        .unwrap();
    assert_eq!(b.count, 8);
    assert_eq!(b.concurrency, 4);
    assert!(b.throughput > 0.0);
    assert!(Path::new(&bdir).join("t0000.jpg").exists());
    assert!(Path::new(&bdir).join("t0007.jpg").exists());

    let st = engine.stats().await;
    assert_eq!(st["thumbs"], 10);
    assert!(st["fails"].as_i64().unwrap() >= 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn trickplay_webp_and_frames() {
    let Some((engine, ff)) = engine_or_skip() else {
        return;
    };
    let dir = TmpDir::new("trickplay").unwrap();
    let (mp4, _) = make_sample(&ff, &dir).unwrap();

    // 默认路径（fps/tile 一次出图，frames=0）
    let base = dir.s("tp_simple");
    let r = engine
        .trickplay(TrickplayParams {
            src: mp4.clone(),
            dst: base.clone(),
            start_sec: Some(0.0),
            span_sec: Some(2.0),
            step_sec: Some(1.0),
            thumb_w: Some(160.0),
            cols: Some(2.0),
            rows: Some(1.0),
            quality: Some(75.0),
            hwaccel: Some(false),
            frames: None,
        })
        .await
        .unwrap();
    assert!(r.ext == "webp" || r.ext == "jpg");
    assert_eq!(r.dst, format!("{base}.{}", r.ext));
    assert!(Path::new(&r.dst).exists());
    assert!(r.cell_w > 0 && r.cell_h > 0);
    assert_eq!(r.cell_w, 160);

    // 逐帧抽帧 + tile 合成路径（frames>1）
    let base2 = dir.s("tp_frames");
    let r2 = engine
        .trickplay(TrickplayParams {
            src: mp4,
            dst: base2.clone(),
            start_sec: Some(0.0),
            span_sec: Some(4.0),
            step_sec: Some(1.0),
            thumb_w: Some(160.0),
            cols: Some(2.0),
            rows: Some(2.0),
            quality: Some(75.0),
            hwaccel: Some(false),
            frames: Some(4.0),
        })
        .await
        .unwrap();
    assert_eq!(r2.dst, format!("{base2}.{}", r2.ext));
    assert!(Path::new(&r2.dst).exists());
    assert!(r2.cell_w > 0 && r2.cell_h > 0);
    assert_eq!(r2.cell_w, 160);

    // 缺参数
    let e = engine
        .trickplay(TrickplayParams {
            dst: base,
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(e.code, "E_PARAM");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn transcode_modes_and_reuse() {
    let Some((engine, ff)) = engine_or_skip() else {
        return;
    };
    let dir = TmpDir::new("transcode").unwrap();
    let (mp4, _) = make_sample(&ff, &dir).unwrap();

    // 并发同参数 transcode：第二个复用（sidecar 合并语义）
    let dst = dir.s("copy1.mp4");
    let p = TranscodeParams {
        src: mp4.clone(),
        dst: dst.clone(),
        preset: None,
        options: None,
    };
    let (r1, r2) = tokio::join!(engine.transcode(p.clone()), engine.transcode(p.clone()));
    let r1 = r1.unwrap();
    let r2 = r2.unwrap();
    assert_eq!(r1.dst, dst);
    assert_eq!(r2.dst, dst);
    assert!(r1.reused || r2.reused, "one of concurrent calls must reuse");
    assert!(!(r1.reused && r2.reused));
    assert!(Path::new(&dst).exists());
    let st = engine.stats().await;
    assert_eq!(st["transcodes"], 1);
    assert_eq!(st["reused"], 1);

    // legacy web720
    let dst720 = dir.s("web720.mp4");
    let r = engine
        .transcode(TranscodeParams {
            src: mp4.clone(),
            dst: dst720.clone(),
            preset: Some("web720".into()),
            options: None,
        })
        .await
        .unwrap();
    assert!(!r.reused);
    assert!(r.ms >= 0.0);
    assert!(std::fs::metadata(&dst720).unwrap().len() > 0);

    // legacy audio
    let dsta = dir.s("audio.m4a");
    engine
        .transcode(TranscodeParams {
            src: mp4.clone(),
            dst: dsta.clone(),
            preset: Some("audio".into()),
            options: None,
        })
        .await
        .unwrap();
    assert!(std::fs::metadata(&dsta).unwrap().len() > 0);

    // options: image 模式
    let dstj = dir.s("frame.jpg");
    engine
        .transcode(TranscodeParams {
            src: mp4.clone(),
            dst: dstj.clone(),
            preset: None,
            options: Some(serde_json::json!({"mode": "image", "size": 64, "quality": 80})),
        })
        .await
        .unwrap();
    assert!(std::fs::metadata(&dstj).unwrap().len() > 0);

    // options: audio 模式
    let dsto = dir.s("voice.mp3");
    engine
        .transcode(TranscodeParams {
            src: mp4.clone(),
            dst: dsto.clone(),
            preset: None,
            options: Some(serde_json::json!({
                "mode": "audio", "format": "mp3", "bitrateKbps": 48, "channels": "mono"
            })),
        })
        .await
        .unwrap();
    assert!(std::fs::metadata(&dsto).unwrap().len() > 0);

    // options: video 模式
    let dstv = dir.s("video480.mp4");
    engine
        .transcode(TranscodeParams {
            src: mp4.clone(),
            dst: dstv.clone(),
            preset: None,
            options: Some(serde_json::json!({
                "mode": "video", "vcodec": "h264", "acodec": "aac",
                "resolution": "480p", "vbitrateKbps": 400, "abrateKbps": 64
            })),
        })
        .await
        .unwrap();
    assert!(std::fs::metadata(&dstv).unwrap().len() > 0);

    // 缺文件
    let e = engine
        .transcode(TranscodeParams {
            src: dir.s("missing.mp4"),
            dst: dir.s("x.mp4"),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(e.code, "E_NO_SRC");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hls_and_cancel() {
    let Some((engine, ff)) = engine_or_skip() else {
        return;
    };
    let dir = TmpDir::new("hls").unwrap();
    let (mp4, _) = make_sample(&ff, &dir).unwrap();
    let hdir = dir.s("hls_out");
    let r = engine
        .hls(HlsParams {
            src: mp4.clone(),
            dir: hdir.clone(),
            preset: Some("720p_3m".into()),
            codec: Some("h264".into()),
            hwaccel: Some("cpu".into()),
            timeout_ms: Some(120_000.0),
            limit_ms: Some(2000.0),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(r.dir, hdir);
    assert_eq!(r.codec, "h264");
    assert_eq!(r.container, "fmp4");
    assert!(r.segments >= 1, "segments={}", r.segments);
    assert!(r.duration_ms > 0, "duration_ms={}", r.duration_ms);
    assert_eq!(r.encoder, "libx264");
    assert_eq!(r.decoder, "cpu");
    assert_eq!(r.pipeline, "cpu");
    assert_eq!(r.vendor, "cpu");
    assert_eq!(r.source.codec, "h264");
    assert!(!r.copy_video);
    assert!(Path::new(&r.playlist).exists());
    let playlist = std::fs::read_to_string(&r.playlist).unwrap();
    assert!(playlist.contains("#EXT-X-MAP"), "fMP4 needs EXT-X-MAP");
    assert!(playlist.contains("seg00000.m4s"));
    assert!(Path::new(&hdir).join(".ffmpeg-args.json").exists());
    assert!(Path::new(&hdir).join("seg00000.m4s").exists());

    // 原画直通：视频/音频都 copy（fMP4 带 EXT-X-MAP，且不下发 -vf / -g）
    let cdir = dir.s("hls_copy");
    let rc = engine
        .hls(HlsParams {
            src: mp4.clone(),
            dir: cdir.clone(),
            preset: Some("original".into()),
            codec: Some("h264".into()),
            passthrough: Some(true),
            src_video_codec: Some("h264".into()),
            src_audio_codec: Some("aac".into()),
            hwaccel: Some("cpu".into()),
            limit_ms: Some(2000.0),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(rc.copy_video);
    assert!(rc.audio_copy);
    assert_eq!(rc.encoder, "copy");
    assert_eq!(rc.decoder, "copy");
    assert_eq!(rc.pipeline, "copy");
    assert_eq!(rc.vendor, "copy");
    assert_eq!(rc.container, "fmp4");
    assert!(rc.segments >= 1);
    let copy_log: Value = serde_json::from_str(
        &std::fs::read_to_string(Path::new(&cdir).join(".ffmpeg-args.json")).unwrap(),
    )
    .unwrap();
    let copy_args: Vec<&str> = copy_log["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    assert!(copy_args.windows(2).any(|w| w == ["-c:v", "copy"]));
    assert!(copy_args.windows(2).any(|w| w == ["-c:a", "copy"]));
    assert!(!copy_args.contains(&"-vf"));
    assert!(!copy_args.contains(&"-g"));

    // 响度归一：-af 必须排在 -g / -force_key_frames 之前（与 TS 参数顺序一致）
    let adir = dir.s("hls_af");
    engine
        .hls(HlsParams {
            src: mp4.clone(),
            dir: adir.clone(),
            preset: Some("720p_3m".into()),
            codec: Some("h264".into()),
            hwaccel: Some("cpu".into()),
            audio_filter: Some("dynaudnorm".into()),
            limit_ms: Some(2000.0),
            ..Default::default()
        })
        .await
        .unwrap();
    let af_log: Value = serde_json::from_str(
        &std::fs::read_to_string(Path::new(&adir).join(".ffmpeg-args.json")).unwrap(),
    )
    .unwrap();
    let af_args: Vec<&str> = af_log["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    let af_pos = af_args.iter().position(|x| *x == "-af").unwrap();
    let g_pos = af_args.iter().position(|x| *x == "-g").unwrap();
    let mid_pos = af_args
        .iter()
        .position(|x| *x == "-max_interleave_delta")
        .unwrap();
    assert!(af_pos < g_pos && g_pos < mid_pos);
    assert_eq!(af_args[af_pos + 1], "dynaudnorm");

    // 取消后同一目录再次 hls 直接 E_CANCELED
    let c = engine
        .cancel(CancelParams { dir: hdir.clone() })
        .await
        .unwrap();
    assert!(c.canceled);
    let e = engine
        .hls(HlsParams {
            src: mp4.clone(),
            dir: hdir.clone(),
            codec: Some("h264".into()),
            hwaccel: Some("cpu".into()),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(e.code, "E_CANCELED");
    assert_eq!(e.message, "ffmpeg canceled");

    // 缺参数 / 缺文件
    let e = engine
        .hls(HlsParams {
            src: String::new(),
            dir: dir.s("x"),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(e.code, "E_PARAM");
    let e = engine
        .hls(HlsParams {
            src: dir.s("missing.mp4"),
            dir: dir.s("x"),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(e.code, "E_NO_SRC");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn encode_remux_transcode_progress() {
    let Some((engine, ff)) = engine_or_skip() else {
        return;
    };
    let dir = TmpDir::new("encode").unwrap();
    let (mp4, _) = make_sample(&ff, &dir).unwrap();

    // remux（preset original）
    let rdir = dir.s("remux");
    let r = engine
        .encode(
            EncodeParams {
                src: mp4.clone(),
                dir: rdir.clone(),
                preset: Some("original".into()),
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(r.dir, rdir);
    assert_eq!(r.file, "out.mkv");
    assert_eq!(r.container, "mkv");
    assert_eq!(r.codec, "h264");
    assert_eq!(r.encoder, "copy");
    assert_eq!(r.decoder, "copy");
    assert_eq!(r.pipeline, "copy");
    assert!(r.degraded_to_cpu.is_none());
    assert!(r.bytes > 0);
    assert!(r.duration_ms > 3000.0);
    assert!(Path::new(&r.dst).exists());
    let v = serde_json::to_value(&r).unwrap();
    assert!(v.get("degradedToCpu").is_none());
    let log: Value = serde_json::from_str(
        &std::fs::read_to_string(Path::new(&rdir).join(".encode.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(log["mode"], "remux");
    assert!(log["at"].is_i64());
    assert!(
        log["args"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x == "matroska")
    );

    // 转码 + 进度回调
    let tdir = dir.s("transcode");
    let events: Arc<Mutex<Vec<EncodeProgressData>>> = Arc::new(Mutex::new(Vec::new()));
    let ev2 = events.clone();
    let cb = Arc::new(move |d: EncodeProgressData| {
        ev2.lock().unwrap().push(d);
    });
    let r = engine
        .encode(
            EncodeParams {
                src: mp4.clone(),
                dir: tdir.clone(),
                preset: Some("1080p_3m".into()),
                codec: Some("h264".into()),
                hwaccel: Some("cpu".into()),
                file: Some("custom.mp4".into()),
                ..Default::default()
            },
            Some(cb),
        )
        .await
        .unwrap();
    assert_eq!(r.dir, tdir);
    assert_eq!(r.file, "custom.mp4");
    assert_eq!(r.container, "mp4");
    assert_eq!(r.codec, "h264");
    assert!(r.encoder.contains("libx264"), "encoder={}", r.encoder);
    assert_eq!(r.decoder, "cpu");
    assert_eq!(r.pipeline, "cpu");
    assert_eq!(r.degraded_to_cpu, Some(false));
    assert!(r.bytes > 0);
    assert!(Path::new(&r.dst).exists());
    let log: Value = serde_json::from_str(
        &std::fs::read_to_string(Path::new(&tdir).join(".encode.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(log["mode"], "transcode");
    assert_eq!(log["codec"], "h264");
    assert_eq!(log["copyVideo"], false);
    let evs = events.lock().unwrap().clone();
    assert!(
        !evs.is_empty(),
        "expected at least one encode_progress event"
    );
    assert_eq!(evs[0].dir, tdir);
    assert_eq!(evs[0].file, "custom.mp4");
    assert!(evs[0].percent >= 0.0 && evs[0].percent <= 99.0);
    assert!(evs[0].out_time_ms >= 0);
    assert!(evs[0].total_ms > 3000.0);

    // cancel 后 encode 会清除取消标记并成功
    let cdir = dir.s("canceled");
    engine
        .cancel(CancelParams { dir: cdir.clone() })
        .await
        .unwrap();
    let r = engine
        .encode(
            EncodeParams {
                src: mp4.clone(),
                dir: cdir.clone(),
                preset: Some("original".into()),
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(r.container, "mkv");
    assert!(Path::new(&r.dst).exists());

    // 缺文件 / cancel 缺参
    let e = engine
        .encode(
            EncodeParams {
                src: dir.s("missing.mp4"),
                dir: dir.s("x"),
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, "E_NO_SRC");
    let e = engine
        .cancel(CancelParams { dir: String::new() })
        .await
        .unwrap_err();
    assert_eq!(e.code, "E_PARAM");
    assert_eq!(e.message, "dir required");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn subtitle_tracks_and_extract() {
    let Some((engine, ff)) = engine_or_skip() else {
        return;
    };
    let dir = TmpDir::new("subtitle").unwrap();
    let (_, with_sub) = make_sample(&ff, &dir).unwrap();

    let tracks = engine
        .subtitle_tracks(SubtitleTracksParams {
            src: with_sub.clone(),
        })
        .await
        .unwrap();
    assert_eq!(tracks.tracks.len(), 1, "tracks={:?}", tracks.tracks);
    let t = &tracks.tracks[0];
    assert_eq!(t.index, 0);
    assert_eq!(t.codec, "mov_text");
    assert_eq!(t.lang.as_deref(), Some("chi"));
    assert!(t.text);

    let out = dir.s("sub/extracted.srt");
    let r = engine
        .extract_subtitle(&with_sub, 0, &out, "srt")
        .await
        .unwrap();
    assert_eq!(r.dst, out);
    assert_eq!(r.ms, 0);
    let body = std::fs::read_to_string(&out).unwrap();
    assert!(body.contains("ColaNasOs"), "body={body}");

    let out_vtt = dir.s("sub/extracted.vtt");
    engine
        .extract_subtitle(&with_sub, 0, &out_vtt, "webvtt")
        .await
        .unwrap();
    let body = std::fs::read_to_string(&out_vtt).unwrap();
    assert!(body.starts_with("WEBVTT"), "body={body}");

    // invoke 兼容入口（index 非数字 / 缺参）
    let e = engine
        .invoke(
            "extractSubtitle",
            serde_json::json!({"src": with_sub, "index": 0.5, "dst": dir.s("x.srt")}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, "E_PARAM");
    assert_eq!(e.message, "src/dst/index required");
    let e = engine
        .subtitle_tracks(SubtitleTracksParams {
            src: dir.s("missing.mp4"),
        })
        .await
        .unwrap_err();
    assert_eq!(e.code, "E_NO_SRC");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bridge_contract_and_unavailable() {
    let ff = find_ffmpeg();
    if !executable_exists(&ff) {
        return;
    }
    let dir = TmpDir::new("bridge").unwrap();
    let (mp4, with_sub) = make_sample(&ff, &dir).unwrap();
    let bridge = colanas_media::MediaBridge::with_ffmpeg(ff);
    assert!(bridge.available());
    assert_eq!(bridge.state(), "stopped");
    assert!(!bridge.cancel(&dir.s("before_start")).await);

    let dst = dir.s("bridge_thumb.jpg");
    let t = bridge.thumb(&mp4, &dst, 128.0, 0.5).await.unwrap();
    assert!(t.ms >= 0.0);
    assert!(Path::new(&dst).exists());
    assert_eq!(bridge.state(), "ready");

    let tracks = bridge.subtitle_tracks(&with_sub).await;
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].codec, "mov_text");
    assert!(
        bridge
            .subtitle_tracks(&dir.s("missing.mp4"))
            .await
            .is_empty()
    );

    // bridge remux：degradedToCpu 归一化为 false（TS 桥同款），engine 层则省略该字段
    let edir = dir.s("bridge_encode");
    let r = bridge
        .encode(
            &mp4,
            &edir,
            colanas_media::EncodeOptions {
                preset: "original".into(),
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(r.container, "mkv");
    assert!(!r.degraded_to_cpu);
    assert!(Path::new(&r.dst).exists());

    // 缺失字幕源：桥层 extract 抛 E_NO_SRC；cancel 空目录返回 false 而不是抛错
    let e = bridge
        .extract_subtitle(&dir.s("missing.mp4"), 0, &dir.s("x.srt"), "srt")
        .await
        .unwrap_err();
    assert_eq!(e.code, "E_NO_SRC");
    assert!(!bridge.cancel("").await);

    bridge.stop().await;
    assert!(!bridge.available());
    assert_eq!(bridge.state(), "stopped");
    let e = bridge
        .thumb(&mp4, &dir.s("after_stop.jpg"), 128.0, 0.0)
        .await
        .unwrap_err();
    assert_eq!(e.code, "E_MEDIA_UNAVAILABLE");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "500 张缩略图基准，手动 --ignored 运行"]
async fn bench_500_smoke() {
    let Some((engine, ff)) = engine_or_skip() else {
        return;
    };
    let dir = TmpDir::new("bench500").unwrap();
    let (mp4, _) = make_sample(&ff, &dir).unwrap();
    let b = tokio::time::timeout(
        Duration::from_secs(180),
        engine.bench(BenchParams {
            src: mp4,
            dir: dir.s("bench"),
            count: Some(500.0),
            size: Some(256.0),
        }),
    )
    .await
    .expect("bench 500 timeout")
    .unwrap();
    assert_eq!(b.count, 500);
    assert_eq!(b.concurrency, 4);
    assert!(b.throughput > 0.0);
    println!("bench 500: ms={:.1} throughput={:.2}/s", b.ms, b.throughput);
}
