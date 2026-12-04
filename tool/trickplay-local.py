#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
本地批量生成 ColaNasOs 进度条缩略图（Trickplay）。

适用场景：影片存放在另一台电脑 / 网络盘上，直接让主 NAS 生成会因为
网络读慢而拖很久。把这个脚本拷到「影片所在的那台电脑」，朝本地磁盘跑，
生成结果放到 <root>/trickplay_out/<key>/，主 NAS 启动时会自动扫描导入。

产物格式与主程序完全一致：
  <root>/trickplay_out/<key>/index.json + s000.webp / s001.webp …
  key = sha1(文件名|时长秒|10|320|10x10|v1)[:32]

抽帧方式与主程序（sidecars/media/main.js 的 seekSampleSprite）保持一致：
  - 一张雪碧图 = 100 格，每格单独 `-ss` 精确 seek，只解该点之前一个关键帧
    （`-skip_frame nokey`），不再整段解码——4K / 长片快一个数量级；
  - 有可用硬解时优先硬解（单帧失败自动重试并回退 CPU）；
  - 抽帧间隔按片长分档（10 / 20 / 25 / 30 秒，见 interval_sec）；
  - 100 帧抽完一次性拼 10x10，没有 libwebp 时自动改用 jpg。

用法：
  python trickplay-local.py                      # 遍历当前目录
  python trickplay-local.py --root D:\\videos     # 指定根目录
  python trickplay-local.py --hwaccel d3d11va    # 指定硬解（auto = 自动探测）
  python trickplay-local.py --jobs 2             # 同时处理 2 部（每部内再 3 路抽帧）
  python trickplay-local.py --workers 3 --threads 2

依赖：Python 3.8+、ffmpeg / ffprobe 在 PATH（或 --ffmpeg/--ffprobe 指定）。
"""
import argparse
import hashlib
import json
import os
import shutil
import subprocess
import threading
from concurrent.futures import ThreadPoolExecutor, as_completed

CELL_W = 320
COLS = 10
ROWS = 10
FRAMES_PER_SPRITE = COLS * ROWS  # 100
# 只进 key：主程序 trickplayKey 里写死的是 10，实际抽帧间隔按时长分档，别混用
KEY_INTERVAL = 10
VERSION = 1
MIN_DURATION_MS = 60_000
VIDEO_EXT = {
    '.mp4', '.mkv', '.avi', '.ts', '.mov', '.wmv', '.m4v', '.flv',
    '.webm', '.rmvb', '.mpg', '.mpeg', '.m2ts', '.iso',
}


def interval_sec(duration_ms: int) -> int:
    """与主程序 trickplayIntervalSec 一致：短片 10s，长片逐步放大到 30s。"""
    minutes = max(0, int(duration_ms)) / 60_000
    if minutes > 90:
        return 30
    if minutes > 60:
        return 25
    if minutes > 30:
        return 20
    return KEY_INTERVAL


def key_of(name: str, duration_ms: int) -> str:
    """与主程序 trickplayKey 完全一致（JS Math.round = 整数 half-up）。"""
    dur_sec = (int(duration_ms) + 500) // 1000
    seed = f"{name}|{dur_sec}|{KEY_INTERVAL}|{CELL_W}|{COLS}x{ROWS}|v{VERSION}"
    return hashlib.sha1(seed.encode('utf-8')).hexdigest()[:32]


def probe(ffprobe_bin: str, src: str):
    out = subprocess.check_output([
        ffprobe_bin, '-v', 'error', '-select_streams', 'v:0',
        '-show_entries', 'stream=width,height:format=duration',
        '-of', 'json', src,
    ])
    j = json.loads(out.decode('utf-8', 'ignore'))
    st = (j.get('streams') or [{}])[0]
    w = int(st.get('width') or 0)
    h = int(st.get('height') or 0)
    dur = float((j.get('format') or {}).get('duration') or 0)
    return w, h, int(round(dur * 1000))


def image_size(ffprobe_bin: str, file: str):
    out = subprocess.check_output([
        ffprobe_bin, '-v', 'error', '-select_streams', 'v:0',
        '-show_entries', 'stream=width,height', '-of', 'csv=p=0', file,
    ])
    parts = out.decode('utf-8', 'ignore').strip().split(',')
    return int(parts[0]), int(parts[1])


def detect_hwaccel(ffmpeg_bin: str) -> str:
    """按优先级挑一个**真的能初始化**的硬解器：NVIDIA(cuda) > d3d11va > qsv > amf。
    光看 `-hwaccels` 不行（它只表示编译进了 ffmpeg，没显卡也会列出来），
    所以这里实际 `-init_hw_device` 试一次，失败就换下一个。"""
    for h in ('cuda', 'd3d11va', 'qsv', 'amf'):
        try:
            r = subprocess.run(
                [ffmpeg_bin, '-hide_banner', '-loglevel', 'error', '-init_hw_device', h,
                 '-f', 'lavfi', '-i', 'testsrc=d=0.1:size=64x64', '-frames:v', '1', '-f', 'null', '-'],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=20,
            )
            if r.returncode == 0:
                return h
        except Exception:  # noqa: BLE001
            pass
    return ''


def can_webp(ffmpeg_bin: str) -> bool:
    """与主程序一致：没编进 libwebp 就退 mjpeg（.jpg）。"""
    try:
        out = subprocess.check_output(
            [ffmpeg_bin, '-hide_banner', '-encoders'],
            stderr=subprocess.STDOUT, timeout=30,
        )
        return b'libwebp' in out
    except Exception:  # noqa: BLE001
        return False


def encoder_args(ext: str, quality: int):
    if ext == 'webp':
        return ['-c:v', 'libwebp', '-quality', str(quality), '-compression_level', '4']
    return ['-c:v', 'mjpeg', '-q:v', '5']


def run_ffmpeg(cmd, timeout: int):
    r = subprocess.run(
        cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=timeout,
    )
    if r.returncode != 0:
        raise RuntimeError(f'ffmpeg exit {r.returncode}')


def sample_frames(args, src: str, start: int, step: int, count: int, frames_dir: str):
    """逐帧 seek：每格一个 ffmpeg，只解一个关键帧；3 路并发。返回实际路径列表（已补齐空格）。"""
    paths = [os.path.join(frames_dir, f'f{i:04d}.png') for i in range(FRAMES_PER_SPRITE)]
    lock = threading.Lock()
    state = {'next': 0, 'last_ok': -1}
    hw = {'broken': not args.hwaccel}

    def grab(t: int, out: str, use_hw: bool) -> bool:
        cmd = [args.ffmpeg, '-hide_banner', '-loglevel', 'error', '-nostdin', '-y',
               '-threads', str(args.threads)]
        if use_hw:
            cmd += ['-hwaccel', args.hwaccel]
        # -skip_frame nokey 必须在 -i 前：只解关键帧，跳过 B/P 帧
        cmd += ['-skip_frame', 'nokey', '-ss', str(max(0, t)), '-i', src,
                '-frames:v', '1', '-vf', f'scale={CELL_W}:-2:flags=bilinear',
                '-an', '-sn', '-dn', out]
        try:
            run_ffmpeg(cmd, 60)
        except Exception:  # noqa: BLE001
            return False
        return os.path.exists(out) and os.path.getsize(out) > 0

    def worker():
        while True:
            with lock:
                i = state['next']
                state['next'] += 1
            if i >= count:
                return
            t = start + i * step
            ok = grab(t, paths[i], not hw['broken'])
            if not ok and not hw['broken']:
                # 偶发硬解失败（设备忙 / 驱动抖动）先重试一次
                ok = grab(t, paths[i], True)
            if not ok and not hw['broken']:
                hw['broken'] = True
                ok = grab(t, paths[i], False)
            if ok:
                with lock:
                    state['last_ok'] = max(state['last_ok'], i)

    with ThreadPoolExecutor(max_workers=max(1, args.workers)) as ex:
        list(ex.map(lambda _: worker(), range(max(1, args.workers))))
    if state['last_ok'] < 0:
        raise RuntimeError('no frames sampled')

    # 补齐到整张网格：缺的格子拿相邻帧顶替（客户端按 count 取格，多出的不显示）
    filler = paths[state['last_ok']]
    for i in range(FRAMES_PER_SPRITE):
        if not os.path.exists(paths[i]):
            shutil.copyfile(filler, paths[i])
        else:
            filler = paths[i]


def compose_tile(args, frames_dir: str, out: str, ext: str):
    run_ffmpeg([
        args.ffmpeg, '-hide_banner', '-loglevel', 'error', '-nostdin', '-y',
        '-i', os.path.join(frames_dir, 'f%04d.png'),
        '-vf', f'tile={COLS}x{ROWS}:padding=0:margin=0',
        '-frames:v', '1', '-pix_fmt', 'yuv420p',
        *encoder_args(ext, args.quality), out,
    ], 120)


def one_pass_tile(args, src: str, start: int, span: int, step: int, out: str, ext: str):
    """老路径兜底：一趟解码 + fps 采样。逐帧 seek 整张失败时才用。"""
    vf = (f'fps=1/{step},scale={CELL_W}:-2:flags=bilinear,'
          f'tile={COLS}x{ROWS}:padding=0:margin=0')

    def once(use_hw: bool):
        cmd = [args.ffmpeg, '-hide_banner', '-loglevel', 'error', '-nostdin', '-y']
        if use_hw:
            cmd += ['-hwaccel', args.hwaccel]
        cmd += ['-skip_frame', 'nokey', '-ss', str(start), '-t', str(span), '-i', src,
                '-vf', vf, '-frames:v', '1', '-an', '-sn', '-dn',
                '-threads', str(args.threads), '-pix_fmt', 'yuv420p',
                *encoder_args(ext, args.quality), out]
        run_ffmpeg(cmd, 180)

    try:
        once(bool(args.hwaccel))
    except Exception:  # noqa: BLE001
        if not args.hwaccel:
            raise
        once(False)


def process(args, path: str):
    name = os.path.basename(path)
    try:
        w, h, dur_ms = probe(args.ffprobe, path)
    except Exception as e:  # noqa: BLE001
        return ('probe_fail', path, str(e))
    if dur_ms < MIN_DURATION_MS or w <= 0 or h <= 0:
        return ('skip', path, f'{dur_ms}ms {w}x{h}')

    key = key_of(name, dur_ms)
    dst = os.path.join(args._out_root, key)
    if os.path.exists(os.path.join(dst, 'index.json')):
        return ('exists', path, key)

    step = interval_sec(dur_ms)
    span = step * FRAMES_PER_SPRITE
    frames = dur_ms // (step * 1000) + 1
    tiles = max(1, (frames + FRAMES_PER_SPRITE - 1) // FRAMES_PER_SPRITE)

    tmp = dst + '.tmp'
    shutil.rmtree(tmp, ignore_errors=True)
    os.makedirs(tmp, exist_ok=True)

    ext = 'webp' if args._webp else 'jpg'
    cell_w, cell_h = CELL_W, int(round(CELL_W * 9 / 16))
    try:
        for n in range(tiles):
            first = n * FRAMES_PER_SPRITE
            count = max(1, min(FRAMES_PER_SPRITE, frames - first))
            start = n * span
            out = os.path.join(tmp, f's{n:03d}.{ext}')
            frames_dir = os.path.join(tmp, f'_f{n:03d}')
            shutil.rmtree(frames_dir, ignore_errors=True)
            os.makedirs(frames_dir, exist_ok=True)
            try:
                sample_frames(args, path, start, step, count, frames_dir)
                compose_tile(args, frames_dir, out, ext)
            except Exception:  # noqa: BLE001
                one_pass_tile(args, path, start, span, step, out, ext)
            finally:
                shutil.rmtree(frames_dir, ignore_errors=True)
            if not os.path.exists(out) or os.path.getsize(out) == 0:
                raise RuntimeError(f'tile {n} empty')
            if n == 0:
                tw, th = image_size(args.ffprobe, out)
                cell_w = max(1, tw // COLS)
                cell_h = max(1, th // ROWS)
    except Exception as e:  # noqa: BLE001
        shutil.rmtree(tmp, ignore_errors=True)
        return ('gen_fail', path, str(e))

    index = {
        'v': VERSION,
        'libraryId': '',  # 主服务导入时补
        'name': name,
        'intervalMs': step * 1000,
        'cellW': cell_w,
        'cellH': cell_h,
        'cols': COLS,
        'rows': ROWS,
        'count': min(frames, tiles * FRAMES_PER_SPRITE),
        'sprites': tiles,
        'ext': ext,
        'durationMs': dur_ms,
    }
    with open(os.path.join(tmp, 'index.json'), 'w', encoding='utf-8') as f:
        json.dump(index, f, ensure_ascii=False, separators=(',', ':'))
    if os.path.exists(dst):
        shutil.rmtree(dst, ignore_errors=True)
    os.rename(tmp, dst)
    return ('ok', path, f'{key} {tiles}张/{step}s/{ext}')


def main():
    ap = argparse.ArgumentParser(description='本地生成 ColaNasOs 进度条缩略图')
    ap.add_argument('--root', default='.', help='遍历的根目录（默认当前目录）')
    ap.add_argument('--out', default='', help='输出目录（默认 <root>/trickplay_out）')
    ap.add_argument('--ffmpeg', default='ffmpeg')
    ap.add_argument('--ffprobe', default='ffprobe')
    ap.add_argument('--hwaccel', default='auto', help='auto / cuda / d3d11va / qsv / amf；cpu = 纯软解')
    ap.add_argument('--jobs', type=int, default=2, help='同时处理的视频数（默认 2）')
    ap.add_argument('--workers', type=int, default=3, help='每张图内并发的抽帧进程数（默认 3）')
    ap.add_argument('--threads', type=int, default=2, help='单个 ffmpeg 的解码线程（默认 2）')
    ap.add_argument('--quality', type=int, default=75, help='webp 质量（默认 75，与主程序一致）')
    args = ap.parse_args()

    if args.hwaccel == 'auto':
        args.hwaccel = detect_hwaccel(args.ffmpeg)
        print(f'[trickplay] 自动硬解: {args.hwaccel or "CPU"}')
    elif args.hwaccel.lower() in ('cpu', 'none', 'off', '0'):
        args.hwaccel = ''
    args._webp = can_webp(args.ffmpeg)
    print(f'[trickplay] 编码: {"webp" if args._webp else "jpg(无 libwebp)"}')

    root = os.path.abspath(args.root)
    out_root = os.path.abspath(args.out) if args.out else os.path.join(root, 'trickplay_out')
    os.makedirs(out_root, exist_ok=True)
    args._out_root = out_root

    paths = []
    for dp, _, files in os.walk(root):
        if os.path.abspath(dp).startswith(out_root):
            continue
        for fn in files:
            if os.path.splitext(fn)[1].lower() in VIDEO_EXT:
                paths.append(os.path.join(dp, fn))
    paths.sort()
    print(f'[trickplay] 共 {len(paths)} 个视频，输出到 {out_root}')

    stat = {}
    if args.jobs > 1:
        with ThreadPoolExecutor(max_workers=args.jobs) as ex:
            futs = [ex.submit(process, args, p) for p in paths]
            for i, fu in enumerate(as_completed(futs), 1):
                r = fu.result()
                stat[r[0]] = stat.get(r[0], 0) + 1
                print(f'[{i}/{len(paths)}] {r[0]:10s} {os.path.basename(r[1])}  {r[2]}')
    else:
        for i, p in enumerate(paths, 1):
            r = process(args, p)
            stat[r[0]] = stat.get(r[0], 0) + 1
            print(f'[{i}/{len(paths)}] {r[0]:10s} {os.path.basename(r[1])}  {r[2]}')

    print('[trickplay] 完成:', ', '.join(f'{k}={v}' for k, v in stat.items()))


if __name__ == '__main__':
    main()
