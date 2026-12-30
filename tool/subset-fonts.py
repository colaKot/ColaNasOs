#!/usr/bin/env python3
"""ColanasSans 字体子集化工具（Web 首屏体积优化）。

背景：`apps/colanas_os/assets/fonts/ColanasSans-{Regular,Medium,Bold}.ttf` 是
Noto Sans SC 的 GB2312 全量（6763 汉字）子集，三个字weight 原始 7.2 MB、brotli 后
约 3.9 MB，比 Flutter Web 引擎 + 应用代码（约 3.2 MB）还大，是 Web 首屏最大单项。

这里把三个字重再收窄为「UI 实际会渲染的字符集合」：
  1. 仓库里所有界面文案字符（Dart 源码 / i18n JSON / 契约 / 更新日志）；
  2. GB2312 一级常用字 3755 个（保证文件名、相册人物名、AI 记忆正文等
     动态中文内容几乎不落到回退字体）；
  3. 源字体自带的全部非 CJK 字符（ASCII、拉丁扩展、标点、全角、符号）。
不在子集里的生僻字（GB2312 二级字等）由 Flutter 字体回退兜底：
Web 端是同一设计族的 Noto Sans SC 本地镜像（`fonts_fallback/`），桌面/安卓是系统字体。

源字体（GB2312 全量版，勿覆盖）放 `resources/fonts-src/`；本脚本只写
`apps/colanas_os/assets/fonts/`。新增界面中文文案后重跑一次即可。

用法：
  python tool/subset-fonts.py             # 重新生成子集字体
  python tool/subset-fonts.py --check     # 只检查当前字体是否覆盖 UI 必需字符
"""
from __future__ import annotations

import glob
import os
import subprocess
import sys
import tempfile

from fontTools.ttLib import TTFont

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SRC_DIR = os.path.join(ROOT, 'resources', 'fonts-src')
OUT_DIR = os.path.join(ROOT, 'apps', 'colanas_os', 'assets', 'fonts')
WEIGHTS = ['Regular', 'Medium', 'Bold']

# 收集界面文案字符的文本来源（相对仓库根）
TEXT_GLOBS = [
    'apps/colanas_os/lib/**/*.dart',
    'packages/**/lib/**/*.dart',
    'contracts/*.json',
    'contracts/messages/*.json',
    'apps/colanas_os/assets/i18n/*.json',
    'apps/colanas_os/web/index.html',
]


def gb2312_level1() -> set[str]:
    chars: set[str] = set()
    for hi in range(0xB0, 0xD8):
        for lo in range(0xA1, 0xFF):
            if hi == 0xD7 and lo > 0xF9:
                break
            try:
                chars.add(bytes([hi, lo]).decode('gb2312'))
            except UnicodeDecodeError:
                pass
    return chars


def ui_chars_from_repo() -> set[str]:
    chars: set[str] = set()
    for pat in TEXT_GLOBS:
        for fp in glob.glob(os.path.join(ROOT, pat), recursive=True):
            if not os.path.isfile(fp):
                continue
            try:
                text = open(fp, encoding='utf-8').read()
            except (UnicodeDecodeError, OSError):
                continue
            chars.update(ch for ch in text if ord(ch) >= 0x20 and ch != '\ufeff')
    return chars


def non_cjk_from_font(font: TTFont) -> set[str]:
    cmap = font.getBestCmap()
    return {chr(cp) for cp in cmap if not (0x4E00 <= cp <= 0x9FFF)}


def build_charset(src_font: TTFont) -> set[str]:
    required = ui_chars_from_repo()
    required |= gb2312_level1()
    required |= non_cjk_from_font(src_font)
    required |= {chr(c) for c in range(0x20, 0x7F)}
    return required


def check() -> int:
    src = TTFont(os.path.join(SRC_DIR, 'ColanasSans-Regular.ttf'))
    wanted = build_charset(src)
    src_cmap = src.getBestCmap()
    # 源字体本身就没有的字符（如 emoji / 假名）交给回退字体，不算缺失
    must_have = {ch for ch in wanted if ord(ch) in src_cmap}
    bad = 0
    for w in WEIGHTS:
        asset = os.path.join(OUT_DIR, f'ColanasSans-{w}.ttf')
        if not os.path.exists(asset):
            print(f'[FAIL] 缺少 {asset}')
            bad += 1
            continue
        f = TTFont(asset)
        cmap = f.getBestCmap()
        missing = sorted(ch for ch in must_have if ord(ch) not in cmap)
        size_mb = os.path.getsize(asset) / 1048576
        if missing:
            print(f'[FAIL] {w}: 缺 {len(missing)} 个必需字符（如 {"".join(missing[:20])}），{size_mb:.2f} MB')
            bad += 1
        else:
            print(f'[ok]   {w}: 覆盖 {len(must_have)} 个必需字符，{len(cmap)} 个字形，{size_mb:.2f} MB')
    if bad:
        print('修复：运行 python tool/subset-fonts.py')
        return 1
    print('字体子集检查通过')
    return 0


def rebuild() -> int:
    src_font_path = os.path.join(SRC_DIR, 'ColanasSans-Regular.ttf')
    src = TTFont(src_font_path)
    if len(src.getBestCmap()) < 7000:
        print(f'[x] 源字体 {src_font_path} 看起来已经被子集化过（cmap {len(src.getBestCmap())}）；请从 git 历史恢复 GB2312 全量版')
        return 1

    wanted = build_charset(src)
    text = ''.join(sorted(wanted))
    with tempfile.NamedTemporaryFile('w', encoding='utf-8', suffix='.txt', delete=False) as tf:
        tf.write(text)
        text_file = tf.name

    try:
        total_before = 0
        total_after = 0
        for w in WEIGHTS:
            src_path = os.path.join(SRC_DIR, f'ColanasSans-{w}.ttf')
            out_path = os.path.join(OUT_DIR, f'ColanasSans-{w}.ttf')
            tmp_out = out_path + '.tmp'
            subprocess.run(
                [sys.executable, '-m', 'fontTools.subset', src_path,
                 f'--text-file={text_file}', f'--output-file={tmp_out}',
                 '--layout-features=*', '--name-IDs=*', '--notdef-outline',
                 '--drop-tables+=vhea,vmtx,DSIG'],
                check=True,
            )
            before = os.path.getsize(src_path)
            after = os.path.getsize(tmp_out)
            total_before += before
            total_after += after
            os.replace(tmp_out, out_path)
            f = TTFont(out_path)
            print(f'{w}: {before / 1048576:.2f} MB -> {after / 1048576:.2f} MB, 字形 {len(f.getGlyphOrder())}（cmap {len(f.getBestCmap())}）')
        print(f'合计: {total_before / 1048576:.2f} MB -> {total_after / 1048576:.2f} MB（原始 TTF）')
    finally:
        os.unlink(text_file)
    return check()


if __name__ == '__main__':
    sys.exit(check() if '--check' in sys.argv else rebuild())