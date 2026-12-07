#!/usr/bin/env python3
"""校验 llama-tts 生成的配音 wav 是否「真的是人话」。

llama-tts 出问题时的表现有两种，退出码都是 0：

1. **饱和噪声**：Vulkan 后端发散，隐变量一路跑飞，声码器把噪声解出来。
   实测特征：直流偏置 -0.68、满幅样本占 67%、RMS -1.7 dB（正常语音 DC ≈ 0.005、
   满幅样本 0、RMS -23 dB 上下）。
2. **撞 -n 上限**：文本比 `-n` 允许的帧数长，超出部分直接不念，且不报错。
   表现是时长恰好等于上限（frames / 12 秒），结尾没有自然停顿。

用法：
    python check-wav.py <wav> [--max-frames N]

--max-frames 传合成时给的 `-n`；不给就只做质量判定，不判截断。
退出码 0 = 通过，1 = 不通过（并打印原因）。
"""
import json
import sys
import wave

import numpy as np


def analyse(path: str) -> dict:
    with wave.open(path, "rb") as w:
        sr = w.getframerate()
        n = w.getnframes()
        raw = w.readframes(n)
    a = np.frombuffer(raw, dtype=np.int16).astype(np.float32) / 32768.0
    if a.size == 0:
        return {"error": "空音频"}

    dc = float(a.mean())
    sat = float((np.abs(a) >= 0.999).mean())
    rms_db = float(20 * np.log10(max(float(np.sqrt((a ** 2).mean())), 1e-9)))
    dur = n / sr

    # 末尾 0.4 秒的能量：正常收尾应该接近静音，贴着满幅说明是截断或发散
    tail = a[-int(sr * 0.4):] if a.size > int(sr * 0.4) else a
    tail_rms = float(20 * np.log10(max(float(np.sqrt((tail ** 2).mean())), 1e-9)))

    return {
        "sr": sr,
        "dur": round(dur, 3),
        "dc": round(dc, 4),
        "sat_pct": round(sat * 100, 3),
        "rms_db": round(rms_db, 1),
        "tail_rms_db": round(tail_rms, 1),
    }


def main(argv: list[str]) -> int:
    if len(argv) < 2:
        print("用法: check-wav.py <wav> [--max-frames N]", file=sys.stderr)
        return 2

    path = argv[1]
    max_frames = None
    if "--max-frames" in argv:
        i = argv.index("--max-frames")
        max_frames = int(argv[i + 1])

    try:
        st = analyse(path)
    except Exception as e:  # noqa: BLE001
        print(json.dumps({"file": path, "ok": False, "reason": f"读不出来：{e}"}, ensure_ascii=False))
        return 1

    reasons = []
    if abs(st["dc"]) > 0.05:
        reasons.append(f"直流偏置 {st['dc']}（正常应接近 0，说明后端发散）")
    if st["sat_pct"] > 1.0:
        reasons.append(f"满幅样本 {st['sat_pct']}%（正常应为 0）")
    if st["rms_db"] < -45:
        reasons.append(f"整体音量 {st['rms_db']} dB（几乎是静音）")
    if st["tail_rms_db"] > -20:
        reasons.append(f"结尾 0.4 秒仍有 {st['tail_rms_db']} dB（没有自然收尾，疑似被截断）")
    if max_frames:
        cap = max_frames / 12.0
        if st["dur"] >= cap - 0.15:
            reasons.append(f"时长 {st['dur']}s 贴着 -n 上限 {cap:.2f}s（文本没念完）")

    out = {"file": path, **st, "ok": not reasons, "reason": "；".join(reasons) or "正常"}
    print(json.dumps(out, ensure_ascii=False))
    return 0 if not reasons else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
