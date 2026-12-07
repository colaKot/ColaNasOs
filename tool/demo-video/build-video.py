#!/usr/bin/env python3
"""把 12 段配音 + 截图合成成一支 1080p 演示片。

输入：
  tool/demo-video/narration.json           分镜与旁白
  .cache/demo-video/voice/nt-XX.wav        配音（tts-gen.js 产出）
  .cache/demo-video/voice/durations.json   实测时长
  site/assets/shots/*.webp                 真机截图

输出：
  .cache/demo-video/frames/*.png   每段的静帧与字幕
  .cache/demo-video/segs/*.mp4     每段的无声视频 + 对齐后的音轨
  dist/demo/colanas-demo-1080p.mp4 成片

用法：
  python tool/demo-video/build-video.py --stills     # 只出静帧，先看版式
  python tool/demo-video/build-video.py              # 全流程
  python tool/demo-video/build-video.py --from nt-06 # 从某段起重做（调试用）
"""
from __future__ import annotations

import argparse
import json
import math
import shutil
import subprocess
import sys
import wave
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter, ImageFont

import numpy as np

ROOT = Path(__file__).resolve().parents[2]
CACHE = ROOT / ".cache" / "demo-video"
VOICE = CACHE / "voice"
FRAMES = CACHE / "frames"
SEGS = CACHE / "segs"
DIST = ROOT / "dist" / "demo"
FFMPEG = ROOT / "vendor" / "ffmpeg" / "ffmpeg.exe"
SPEC = ROOT / "tool" / "demo-video" / "narration.json"

W, H, FPS = 1920, 1080, 30
LEAD, TAIL = 0.70, 0.65          # 每段配音前后的留白
FADE = 0.35

FONT_BOLD = "C:/Windows/Fonts/msyhbd.ttc"
FONT_REG = "C:/Windows/Fonts/msyh.ttc"

BG_TOP = (9, 13, 24)
BG_BOT = (17, 27, 47)
INK = (243, 247, 253)
MUTED = (150, 166, 192)
ACCENT = (86, 160, 255)
CYAN = (54, 219, 196)


def font(size: int, bold: bool = False) -> ImageFont.FreeTypeFont:
    return ImageFont.truetype(FONT_BOLD if bold else FONT_REG, size)


def bg_canvas(w: int = W, h: int = H) -> Image.Image:
    """深色渐变底 + 两团冷光，和后端界面同一套色调。

    用 numpy 一次算完：贴图 + 蒙版的做法在边缘会留下可见的矩形接缝。
    """
    yy, xx = np.mgrid[0:h, 0:w].astype(np.float32)
    ty = yy / max(1, h - 1)
    base = np.zeros((h, w, 3), np.float32)
    for i in range(3):
        base[..., i] = BG_TOP[i] * (1 - ty) + BG_BOT[i] * ty

    def glow(cx: float, cy: float, r: float, color: tuple[int, int, int], amp: float) -> None:
        d2 = ((xx - cx) ** 2 + (yy - cy) ** 2) / (r * r)
        g = np.exp(-d2 * 1.9) * amp
        base[:] += g[..., None] * np.array(color, np.float32)

    glow(-0.06 * w, 1.02 * h, 0.80 * w, ACCENT, 0.62)
    glow(1.03 * w, -0.10 * h, 0.52 * w, CYAN, 0.26)

    # 四角压暗一点，画面不散
    edge = np.minimum(np.minimum(xx, w - 1 - xx), np.minimum(yy, h - 1 - yy))
    vig = 1.0 - 0.28 * np.exp(-edge / (0.12 * w))
    base *= vig[..., None]

    np.clip(base, 0, 255, out=base)
    return Image.fromarray(base.astype(np.uint8))


def wrap(draw: ImageDraw.ImageDraw, text: str, f: ImageFont.FreeTypeFont, max_w: int) -> list[str]:
    lines, cur = [], ""
    for ch in text:
        if ch == "\n":
            lines.append(cur)
            cur = ""
            continue
        if draw.textlength(cur + ch, font=f) > max_w and cur:
            lines.append(cur)
            cur = ch
        else:
            cur += ch
    if cur:
        lines.append(cur)
    return lines


def logo(size: int) -> Image.Image:
    src = Image.open(ROOT / "resources" / "icon.png").convert("RGBA")
    src = src.resize((size, size), Image.LANCZOS)
    mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, size - 1, size - 1), radius=int(size * 0.24), fill=255)
    out = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    out.paste(src, (0, 0), mask)
    return out


def draw_card(seg: dict, idx: int, total: int) -> Image.Image:
    """章节卡：编号 / 标题 / 副标 / 要点。文字块整体垂直居中，底部留给字幕。"""
    img = bg_canvas()
    d = ImageDraw.Draw(img)
    x = 150

    tf = font(78, True)
    sf = font(34)
    bf = font(32)
    title_lines = wrap(d, seg["title"], tf, 1500)
    sub_lines = wrap(d, seg["subtitle"], sf, 1420)
    bullets = seg.get("bullets") or []

    block_h = 100 * len(title_lines) + 36 + 54 * len(sub_lines)
    if bullets:
        block_h += 50 + 68 * len(bullets)
    y = max(190, (H - block_h) // 2 - 46)

    d.text((x, y - 78), f"{idx:02d} / {total:02d}", font=font(30, True), fill=CYAN)
    d.rounded_rectangle((x, y - 40, x + 74, y - 36), radius=2, fill=(*ACCENT, 255))

    for line in title_lines:
        d.text((x, y), line, font=tf, fill=INK)
        y += 100

    y += 36
    for line in sub_lines:
        d.text((x, y), line, font=sf, fill=MUTED)
        y += 54

    if bullets:
        y += 50
        for b in bullets:
            d.ellipse((x + 4, y + 18, x + 14, y + 28), fill=CYAN)
            d.text((x + 36, y), b, font=bf, fill=(221, 231, 245))
            y += 68
    return img


def draw_title_card(seg: dict) -> Image.Image:
    img = bg_canvas()
    d = ImageDraw.Draw(img)
    lg = logo(190)
    img.paste(lg, ((W - 190) // 2, 300), lg)

    nf = font(102, True)
    name = "ColaNasOs"
    nw = d.textlength(name, font=nf)
    d.text(((W - nw) / 2, 520), name, font=nf, fill=INK)

    sf = font(38)
    sub = seg["subtitle"]
    sw = d.textlength(sub, font=sf)
    d.text(((W - sw) / 2, 660), sub, font=sf, fill=MUTED)

    line_w = 220
    d.rounded_rectangle(((W - line_w) / 2, 742, (W + line_w) / 2, 745), radius=2, fill=(*ACCENT, 255))

    uf = font(26)
    url = "cola.gexuan.net"
    uw = d.textlength(url, font=uf)
    d.text(((W - uw) / 2, 800), url, font=uf, fill=(120, 137, 165))
    return img


def draw_outro(seg: dict) -> Image.Image:
    img = bg_canvas()
    d = ImageDraw.Draw(img)
    lg = logo(120)
    img.paste(lg, ((W - 120) // 2, 330), lg)

    tf = font(64, True)
    tw = d.textlength(seg["title"], font=tf)
    d.text(((W - tw) / 2, 490), seg["title"], font=tf, fill=INK)

    sf = font(32)
    sub = "github.com/colaKot/ColaNasOs   ·   GPL-3.0"
    sw = d.textlength(sub, font=sf)
    d.text(((W - sw) / 2, 600), sub, font=sf, fill=MUTED)

    uf = font(28)
    url = "cola.gexuan.net"
    uw = d.textlength(url, font=uf)
    d.text(((W - uw) / 2, 690), url, font=uf, fill=(*ACCENT, 255))
    return img


def draw_shot(seg: dict) -> Image.Image:
    """真机截图：模糊放大当底，居中放一张带阴影圆角的窗口。"""
    shot_path = ROOT / seg["shot"]
    shot = Image.open(shot_path).convert("RGB")

    bg = shot.copy()
    scale = max(W / bg.width, H / bg.height) * 1.12
    bg = bg.resize((int(bg.width * scale), int(bg.height * scale)), Image.LANCZOS)
    bg = bg.crop(((bg.width - W) // 2, (bg.height - H) // 2, (bg.width + W) // 2, (bg.height + H) // 2))
    bg = bg.filter(ImageFilter.GaussianBlur(34))
    dark = Image.new("RGB", (W, H), (6, 10, 18))
    bg = Image.blend(bg, dark, 0.72)

    canvas = bg.copy()

    # 窗口尺寸：给底部字幕留出干净的一条，不与窗口边缘打架
    box_w, box_h = 1560, 850
    k = min(box_w / shot.width, box_h / shot.height)
    sw, sh = int(shot.width * k), int(shot.height * k)
    card = shot.resize((sw, sh), Image.LANCZOS)

    mask = Image.new("L", (sw, sh), 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, sw - 1, sh - 1), radius=16, fill=255)

    px, py = (W - sw) // 2, (H - sh) // 2 - 64
    shadow = Image.new("RGBA", (W, H), (0, 0, 0, 0))
    ImageDraw.Draw(shadow).rounded_rectangle((px - 6, py + 12, px + sw + 6, py + sh + 18), radius=22, fill=(0, 0, 0, 200))
    canvas = Image.alpha_composite(canvas.convert("RGBA"), shadow.filter(ImageFilter.GaussianBlur(22))).convert("RGB")

    canvas.paste(card, (px, py), mask)
    # 一圈很淡的描边，避免窗口和背景糊在一起
    ImageDraw.Draw(canvas).rounded_rectangle((px, py, px + sw - 1, py + sh - 1), radius=16, outline=(255, 255, 255, 26), width=1)
    return canvas


def still_for(seg: dict, idx: int, total: int) -> Image.Image:
    shot = seg["shot"]
    if shot.startswith("card:"):
        kind = shot.split(":", 1)[1]
        if kind == "title":
            return draw_title_card(seg)
        if kind == "outro":
            return draw_outro(seg)
        return draw_card(seg, idx, total)
    return draw_shot(seg)


# ---------------------------------------------------------------- 音频

def wav_info(p: Path) -> tuple[int, int]:
    with wave.open(str(p), "rb") as w:
        return w.getframerate(), w.getnchannels()


def pad_wav(src: Path, dst: Path, lead: float, tail: float) -> float:
    sr, ch = wav_info(src)
    with wave.open(str(src), "rb") as w:
        frames = w.readframes(w.getnframes())
    pre = b"\x00\x00" * int(sr * lead) * ch
    post = b"\x00\x00" * int(sr * tail) * ch
    with wave.open(str(dst), "wb") as w:
        w.setnchannels(ch)
        w.setsampwidth(2)
        w.setframerate(sr)
        w.writeframes(pre + frames + post)
    return (len(pre) + len(frames) + len(post)) / 2 / ch / sr


# ---------------------------------------------------------------- 字幕

def sentences(text: str, max_chars: int = 26) -> list[str]:
    out, cur = [], ""
    for ch in text:
        cur += ch
        if ch in "。！？；" and len(cur) >= 8:
            out.append(cur.strip())
            cur = ""
        elif len(cur) >= max_chars and ch in "，、,":
            out.append(cur.strip())
            cur = ""
    if cur.strip():
        out.append(cur.strip())
    return out


def ass_time(t: float) -> str:
    h = int(t // 3600)
    m = int(t % 3600 // 60)
    s = t % 60
    return f"{h}:{m:02d}:{s:05.2f}"


def build_ass(events: list[tuple[float, float, str]]) -> str:
    head = """[Script Info]
ScriptType: v4.00+
PlayResX: 1920
PlayResY: 1080
WrapStyle: 2
ScaledBorderAndShadow: yes

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: CN,Microsoft YaHei,46,&H00F3F7FD,&H000000FF,&H00202024,&HA0000000,0,0,0,0,100,100,0.6,0,1,2.2,1.6,2,180,180,96,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
"""
    body = []
    for t0, t1, text in events:
        body.append(f"Dialogue: 0,{ass_time(t0)},{ass_time(t1)},CN,,0,0,0,,{text}")
    return head + "\n".join(body) + "\n"


def two_lines(s: str) -> str:
    """超过 26 字拆两行：优先在标点后断，避免第二行以标点开头。"""
    n = len(s)
    if n <= 26:
        return s
    mid = n / 2
    best = None
    # 第一轮只认逗号句号这类「段落级」标点；第二轮退到顿号，也绝不切在词中间
    for marks in ("，。：；,:", "、，。：；,:"):
        for i, ch in enumerate(s[:-1]):
            if ch in marks and 0.3 * n <= i + 1 <= 0.78 * n:
                if best is None or abs(i + 1 - mid) < abs(best - mid):
                    best = i + 1
        if best is not None:
            break
    if best is None:
        best = int(round(mid))
        while best < n - 1 and s[best] in "，、：；,。！？":
            best += 1
    return s[:best] + r"\N" + s[best:]


# ---------------------------------------------------------------- 主流程

def run(cmd: list[str], cwd: Path | None = None) -> None:
    r = subprocess.run(cmd, cwd=str(cwd) if cwd else None, capture_output=True, text=True, encoding="utf-8", errors="replace")
    if r.returncode != 0:
        tail = (r.stderr or "").strip().splitlines()[-8:]
        raise RuntimeError("命令失败：\n" + "\n".join(tail))


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--stills", action="store_true", help="只渲染静帧")
    ap.add_argument("--from", dest="start", default=None, help="从某段 id 开始重做")
    args = ap.parse_args()

    spec = json.loads(SPEC.read_text(encoding="utf-8"))
    segs = spec["segments"]
    total = len(segs)
    durs_path = VOICE / "durations.json"
    if not durs_path.exists():
        print("缺少 durations.json，先跑 node tool/demo-video/tts-gen.js", file=sys.stderr)
        return 2
    durs = {s["id"]: s["dur"] for s in json.loads(durs_path.read_text(encoding="utf-8"))["segments"]}

    FRAMES.mkdir(parents=True, exist_ok=True)
    SEGS.mkdir(parents=True, exist_ok=True)
    DIST.mkdir(parents=True, exist_ok=True)

    offsets: list[tuple[str, float, float, float]] = []  # id, 起始, 语音起始, 时长
    t = 0.0
    events: list[tuple[float, float, str]] = []

    print(f"{'段':<7}{'场景':<12}{'静帧':>6}{'总长':>8}")
    for i, seg in enumerate(segs, start=1):
        dur = float(durs[seg["id"]])
        seg_total = LEAD + dur + TAIL
        still = still_for(seg, i, total)
        still.save(FRAMES / f"{seg['id']}.png")

        # 字幕：按字数把这一段的语音时长摊到每个句子上。
        # `sub` 是「念稿之外的字幕写法」——念稿里为了 TTS 把 4K 写成「四K」，
        # 字幕仍然要显示 4K。
        base = seg.get("sub") or seg["text"]
        sents = sentences(base)
        weights = [len(s) for s in sents]
        turn = dur / sum(weights)
        cur = t + LEAD
        for s, wg in zip(sents, weights):
            span = wg * turn
            events.append((cur + 0.05, cur + span - 0.05, two_lines(s)))
            cur += span

        offsets.append((seg["id"], t, t + LEAD, seg_total))
        t += seg_total
        print(f"{seg['id']:<7}{seg['scene']:<12}{'ok':>6}{seg_total:>7.2f}s")

    (CACHE / "subs.ass").write_text(build_ass(events), encoding="utf-8")
    print(f"\n总时长 {t:.2f}s，字幕 {len(events)} 条 -> .cache/demo-video/subs.ass")

    if args.stills:
        print("静帧已出：.cache/demo-video/frames/")
        return 0

    # 音轨：每段加前后留白后拼成一条
    parts: list[Path] = []
    for seg in segs:
        src = VOICE / f"{seg['id']}.wav"
        dst = SEGS / f"{seg['id']}.wav"
        pad_wav(src, dst, LEAD, TAIL)
        parts.append(dst)
    list_file = SEGS / "audio.txt"
    list_file.write_text("\n".join(f"file '{p.name}'" for p in parts), encoding="utf-8")
    master = SEGS / "master.wav"
    run([str(FFMPEG), "-y", "-hide_banner", "-f", "concat", "-safe", "0", "-i", str(list_file), "-c", "copy", str(master)])

    # 每段无声视频
    videos: list[Path] = []
    start_idx = 0
    if args.start:
        ids = [s["id"] for s in segs]
        if args.start in ids:
            start_idx = ids.index(args.start)
    for seg, (sid, t0, ts, seg_total) in zip(segs, offsets):
        out = SEGS / f"{sid}.mp4"
        if segs.index(seg) < start_idx and out.exists():
            videos.append(out)
            continue
        frames = max(2, int(round(seg_total * FPS)))
        zoom_in = segs.index(seg) % 2 == 0
        z = f"min(1+0.045*on/{frames},1.045)" if zoom_in else f"max(1.045-0.045*on/{frames},1.0)"
        vf = (
            "scale=2560:1440,"
            f"zoompan=z='{z}':x='iw/2-(iw/zoom/2)':y='ih/2-(ih/zoom/2)':d={frames}:s={W}x{H}:fps={FPS},"
            f"fade=t=in:st=0:d={FADE},fade=t=out:st={seg_total - FADE:.2f}:d={FADE}"
        )
        run([
            str(FFMPEG), "-y", "-hide_banner", "-loop", "1", "-framerate", str(FPS),
            "-i", str(FRAMES / f"{sid}.png"), "-t", f"{seg_total:.3f}",
            "-vf", vf, "-an", "-c:v", "libx264", "-preset", "medium", "-crf", "18",
            "-pix_fmt", "yuv420p", "-r", str(FPS), str(out),
        ])
        videos.append(out)
        print(f"  {sid} 视频段完成")

    vlist = SEGS / "video.txt"
    vlist.write_text("\n".join(f"file '{p.name}'" for p in videos), encoding="utf-8")
    silent = SEGS / "silent.mp4"
    run([str(FFMPEG), "-y", "-hide_banner", "-f", "concat", "-safe", "0", "-i", str(vlist), "-c", "copy", str(silent)])

    final = DIST / "colanas-demo-1080p.mp4"
    run([
        str(FFMPEG), "-y", "-hide_banner", "-i", str(silent), "-i", str(master),
        "-vf", "ass=subs.ass",
        "-af", "volume=2.0,alimiter=limit=0.79:level=false",
        "-c:v", "libx264", "-preset", "medium", "-crf", "18", "-pix_fmt", "yuv420p",
        "-c:a", "aac", "-b:a", "192k", "-ac", "2",
        "-shortest", "-movflags", "+faststart", str(final),
    ], cwd=CACHE)

    print(f"\n成片：{final.relative_to(ROOT)}  ({final.stat().st_size / 1024 / 1024:.1f} MB)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
