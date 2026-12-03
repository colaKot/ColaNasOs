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

用法：
  python trickplay-local.py                      # 遍历当前目录
  python trickplay-local.py --root D:\\videos     # 指定根目录
  python trickplay-local.py --hwaccel d3d11va    # 有显卡时加速（可选）
  python trickplay-local.py --jobs 2             # 同时处理 2 部

依赖：Python 3.8+、ffmpeg / ffprobe 在 PATH（或 --ffmpeg/--ffprobe 指定）。
"""
import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor, as_completed

CELL_W = 320
COLS = 10
ROWS = 10
INTERVAL = 10
SPAN = INTERVAL * COLS * ROWS  # 1000
VERSION = 1
MIN_DURATION_MS = 60_000
VIDEO_EXT = {
    '.mp4', '.mkv', '.avi', '.ts', '.mov', '.wmv', '.m4v', '.flv',
    '.webm', '.rmvb', '.mpg', '.mpeg', '.m2ts', '.iso',
}


def key_of(name: str, duration_ms: int) -> str:
    """与主程序 trickplayKey 完全一致（JS Math.round = 整数 half-up）。"""
    dur_sec = (int(duration_ms) + 500) // 1000
    seed = f"{name}|{dur_sec}|{INTERVAL}|{CELL_W}|{COLS}x{ROWS}|v{VERSION}"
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
    5070Ti 这类 N 卡会选 cuda。光看 `-hwaccels` 不行（它只表示编译进了 ffmpeg，
    没显卡也会列出来），所以这里实际 `-init_hw_device` 试一次，失败就换下一个。"""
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


def _run_ffmpeg(ffmpeg_bin: str, hwaccel: str, src: str, start: int, out: str):
    vf = (f"fps=1/{INTERVAL},scale={CELL_W}:-2:flags=bilinear,"
          f"tile={COLS}x{ROWS}:padding=0:margin=0")
    cmd = [ffmpeg_bin, '-hide_banner', '-loglevel', 'error', '-y', '-nostdin']
    if hwaccel:
        cmd += ['-hwaccel', hwaccel]
    # -skip_frame nokey 是提速关键（必须放在 -i 前）：fps=1/10 只按时间戳取帧，
    # 画面不变，但解码器只解关键帧——不加这一条会把 1000 秒窗口内几万帧全解完。
    cmd += ['-skip_frame', 'nokey']
    cmd += [
        '-ss', str(start), '-t', str(SPAN), '-i', src, '-vf', vf,
        '-frames:v', '1', '-an', '-sn', '-dn', '-threads', '2',
        '-pix_fmt', 'yuv420p', '-c:v', 'libwebp', '-quality', '75', out,
    ]
    subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def gen_tile(ffmpeg_bin: str, hwaccel: str, src: str, start: int, out: str):
    """硬件解码失败（驱动/编码不被支持）时自动退回 CPU，不让整部片失败。"""
    try:
        _run_ffmpeg(ffmpeg_bin, hwaccel, src, start, out)
    except Exception:  # noqa: BLE001
        if hwaccel:
            _run_ffmpeg(ffmpeg_bin, '', src, start, out)
        else:
            raise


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

    dur_sec = dur_ms / 1000.0
    frames = int(dur_sec // INTERVAL) + 1
    tiles = max(1, -(-frames // (COLS * ROWS)))  # ceil

    tmp = dst + '.tmp'
    shutil.rmtree(tmp, ignore_errors=True)
    os.makedirs(tmp, exist_ok=True)

    cell_w, cell_h = CELL_W, max(2, int(round(CELL_W * 9 / 16 / 2)) * 2)
    for n in range(tiles):
        out = os.path.join(tmp, f's{n:03d}.webp')
        try:
            gen_tile(args.ffmpeg, args.hwaccel, path, n * SPAN, out)
        except Exception as e:  # noqa: BLE001
            shutil.rmtree(tmp, ignore_errors=True)
            return ('gen_fail', path, str(e))
        if not os.path.exists(out) or os.path.getsize(out) == 0:
            shutil.rmtree(tmp, ignore_errors=True)
            return ('empty', path, f'tile {n}')
        if n == 0:
            tw, th = image_size(args.ffprobe, out)
            cell_w = max(1, tw // COLS)
            cell_h = max(1, th // ROWS)

    index = {
        'v': VERSION,
        'libraryId': '',  # 主服务导入时补
        'name': name,
        'intervalMs': INTERVAL * 1000,
        'cellW': cell_w,
        'cellH': cell_h,
        'cols': COLS,
        'rows': ROWS,
        'count': min(frames, tiles * COLS * ROWS),
        'sprites': tiles,
        'ext': 'webp',
        'durationMs': dur_ms,
    }
    with open(os.path.join(tmp, 'index.json'), 'w', encoding='utf-8') as f:
        json.dump(index, f, ensure_ascii=False)
    if os.path.exists(dst):
        shutil.rmtree(dst, ignore_errors=True)
    os.rename(tmp, dst)
    return ('ok', path, key)


def main():
    ap = argparse.ArgumentParser(description='本地生成 ColaNasOs 进度条缩略图')
    ap.add_argument('--root', default='.', help='遍历的根目录（默认当前目录）')
    ap.add_argument('--out', default='', help='输出目录（默认 <root>/trickplay_out）')
    ap.add_argument('--ffmpeg', default='ffmpeg')
    ap.add_argument('--ffprobe', default='ffprobe')
    ap.add_argument('--hwaccel', default='auto', help='auto / cuda / d3d11va / qsv；cpu = 纯软解')
    ap.add_argument('--jobs', type=int, default=4, help='并发处理的视频数（默认 4）')
    args = ap.parse_args()

    if args.hwaccel == 'auto':
        args.hwaccel = detect_hwaccel(args.ffmpeg)
        print(f'[trickplay] 自动硬解: {args.hwaccel or "CPU"}')
    elif args.hwaccel.lower() in ('cpu', 'none', 'off', '0'):
        args.hwaccel = ''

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
                print(f'[{i}/{len(paths)}] {r[0]:10s} {os.path.basename(r[1])}')
    else:
        for i, p in enumerate(paths, 1):
            r = process(args, p)
            stat[r[0]] = stat.get(r[0], 0) + 1
            print(f'[{i}/{len(paths)}] {r[0]:10s} {os.path.basename(r[1])}')

    print('[trickplay] 完成:', ', '.join(f'{k}={v}' for k, v in stat.items()))


if __name__ == '__main__':
    main()
