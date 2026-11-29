#!/usr/bin/env python
"""按演员姓名去 JavDB 抓头像，补 `jp_actors.thumb_path` 并立刻落盘。

用途：TMDB 上查不到的日本演员（JavDB 图床 `c0.jdbstatic.com` 是这些头像的
主来源）。服务端的自动补源已经覆盖了 TMDB 那一路，这个脚本是人工兜底。

特点：
  - 命中即下载（带 `referer: https://javdb.com/`），写完 `avatar_file` 服务端
    立刻就能出图，不用再等后台任务；
  - 断点续跑：搜过没找到的记在 `.devdata/_javdb_tried.txt`，下次跳过；
  - JavDB 对搜索限流很狠（每 2~3 次就 403），被拦时不记失败、退避后跳过，
    所以慢是正常的 —— 反复跑几次才能扫完。

用法（在仓库根目录）：
    python tool/maintenance/actor-avatar-javdb.py --delay 4
    python tool/maintenance/actor-avatar-javdb.py --dry 5      # 只看结果不写库
"""


from __future__ import annotations

import argparse
import json
import os
import pathlib
import random
import re
import sqlite3
import sys
import time
import unicodedata
import urllib.error
import urllib.parse
import urllib.request

# 默认按 Windows 上的数据目录，可用 COLANAS_DATA_DIR 覆盖
DATA_DIR = os.environ.get('COLANAS_DATA_DIR') or os.path.join(
    os.environ.get('APPDATA', ''), 'colanas_os_server'
)
DB = os.path.join(DATA_DIR, 'colanas.sqlite')
_DB = None
TRIED = pathlib.Path('.devdata/_javdb_tried.txt')  # 断点记录（已 gitignore）
VARIANTS = {
    '亜': '亞', '澤': '沢', '邊': '辺', '濱': '浜', '髙': '高', '䑓': '台',
    '竜': '龍', '國': '国',
    # 简繁常混：库里存简体、JavDB 用繁体（或反过来）
    '丽': '麗', '泽': '沢', '边': '辺', '滨': '浜', '龙': '龍', '亚': '亞',
    '岛': '島', '绘': '繪', '樱': '櫻', '纯': '純', '爱': '愛', '优': '優',
}
UA = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36'


CACHE_DIR = os.path.join(DATA_DIR, 'actor-avatars')


def download_avatar(actor_id: str, url: str) -> str:
    """按服务端的命名规则落盘（sha1(actor_id|url)[:20] + 扩展名）。"""
    import hashlib
    import os
    import subprocess

    ext = '.jpg'
    low = url.lower()
    for e in ('.jpeg', '.png', '.webp', '.gif', '.avif'):
        if e in low:
            ext = '.jpg' if e == '.jpeg' else e
            break
    fname = hashlib.sha1(f'{actor_id}|{url}'.encode()).hexdigest()[:20] + ext
    dest = os.path.join(CACHE_DIR, fname)
    if os.path.isfile(dest) and os.path.getsize(dest) > 1024:
        return 'cached'
    r = subprocess.run(
        ['curl', '-sL', '-x', 'http://127.0.0.1:21578', '-m', '25',
         *(['-x', os.environ.get('COLANAS_PROXY', 'http://127.0.0.1:21578')]
           if os.environ.get('COLANAS_PROXY', 'http://127.0.0.1:21578') else []),
         '-A', UA, '-e', 'https://javdb.com/', '-o', dest, url],
        capture_output=True,
    )
    if r.returncode == 0 and os.path.isfile(dest) and os.path.getsize(dest) > 1024:
        c2 = _DB.cursor()
        c2.execute('update jp_actors set avatar_file=?, avatar_src=?, avatar_at=?, avatar_err=null where id=?',
                   (fname, url, int(time.time()), actor_id))
        _DB.commit()
        return 'saved'
    return 'dl-fail'


def actor_key(name: str) -> str:
    s = unicodedata.normalize('NFKC', str(name or ''))
    s = ''.join(ch for ch in s if ch not in ' \u3000·・.．')
    out = []
    for ch in s:
        o = ord(ch)
        if 0x3041 <= o <= 0x3096:
            out.append(chr(o + 0x60))
        elif ch in VARIANTS:
            out.append(VARIANTS[ch])
        else:
            out.append(ch)
    return ''.join(out).lower()


def same(a: str, b: str) -> bool:
    x, y = actor_key(a), actor_key(b)
    if not x or not y:
        return False
    if x == y:
        return True
    # 双向包含且公共长度 ≥3（与 server 的 sameActorName 同口径）
    short, long = (x, y) if len(x) <= len(y) else (y, x)
    return len(short) >= 3 and short in long


BLOCK = re.compile(r'<div class="box actor-box">([\s\S]{0,800}?)</div>', re.I)


def pick(html: str, query: str):
    for m in BLOCK.finditer(html):
        blk = m.group(1)
        t = re.search(r'title="([^"]*)"', blk)
        src = re.search(r'<img[^>]+src="([^"]+)"', blk)
        name = (t.group(1) if t else '') or ''
        if not name:
            n2 = re.search(r'<strong>\s*([^<]+?)\s*</strong>', blk)
            name = n2.group(1) if n2 else ''
        if not same(name, query):
            continue
        url = (src.group(1) if src else '').strip()
        if not url or 'actor_unknow' in url:
            continue
        return name, url
    return None


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument('--dry', type=int, default=0)
    ap.add_argument('--delay', type=float, default=6.0)
    ap.add_argument('--base', default='https://javdb.com')
    ap.add_argument('--proxy', default=os.environ.get('COLANAS_PROXY', 'http://127.0.0.1:21578'),
                    help='下载图片用的 HTTP 代理，留空直连')
    args = ap.parse_args()

    global _DB
    db = sqlite3.connect(DB, timeout=20)
    db.execute('pragma busy_timeout=20000')
    _DB = db
    c = db.cursor()
    syscfg = json.loads(c.execute("select value from config where key='system.settings'").fetchone()[0])
    proxy = (syscfg.get('proxy') or '').strip()
    opener = urllib.request.build_opener(
        urllib.request.ProxyHandler({'http': proxy, 'https': proxy} if proxy else {})
    )

    rows = c.execute(
        "select id, name from jp_actors where trim(coalesce(thumb_path,''))='' order by updated_at desc"
    ).fetchall()
    tried = set()
    if TRIED.exists():
        tried = {x.strip() for x in TRIED.read_text(encoding='utf-8').split() if x.strip()}
    rows = [r for r in rows if r[0] not in tried]
    rows = [r for r in rows if re.search(r'[぀-ヿ一-鿿]', r[1] or '')]
    print(f'待补 {len(rows)} 位（已跳过 {len(tried)} 位试过的）  base={args.base}', flush=True)

    def fetch(name: str):
        q = urllib.parse.urlencode({'f': 'actor', 'q': ' '.join(str(name).split())})
        req = urllib.request.Request(
            f'{args.base}/search?{q}',
            headers={
                'user-agent': UA,
                'cookie': 'over18=1; locale=zh',
                'accept-language': 'zh-CN,zh;q=0.9',
                'accept': 'text/html,application/xhtml+xml',
            },
        )
        for attempt in range(3):
            try:
                with opener.open(req, timeout=15) as r:
                    html = r.read().decode('utf-8', 'replace')
                    if 'id="actors"' not in html and 'actor-box' not in html:
                        time.sleep(6 + attempt * 6)
                        continue
                    return html
            except urllib.error.HTTPError as e:
                if e.code in (403, 429, 503):
                    time.sleep(8 + attempt * 8)
                    continue
                return None
            except Exception:
                time.sleep(3)
        return None

    filled = 0
    blocked = 0
    t0 = time.time()
    for i, (aid, name) in enumerate(rows, 1):
        if args.dry and i > args.dry:
            break
        html = fetch(name)
        time.sleep(args.delay + random.uniform(0, 0.8))
        if html is None:
            # 被拦：不记 tried（下次还能重试），退避后跳过这位
            blocked += 1
            wait = 300 if blocked % 3 == 0 else 60
            print(f'  [blocked] {name}（第 {blocked} 次，等 {wait}s）', flush=True)
            time.sleep(wait)
            continue
        blocked = 0
        got = pick(html, name)
        if not got:
            if not args.dry:
                with TRIED.open('a', encoding='utf-8') as fh:
                    fh.write(aid + '\n')
            print(f'  [miss] {name}', flush=True)
            continue
        hit_name, url = got
        if args.dry:
            print(f'  [hit ] {name} -> {hit_name} {url}', flush=True)
            filled += 1
            continue
        c.execute(
            "update jp_actors set thumb_path=?, avatar_err=null, updated_at=? "
            "where id=? and trim(coalesce(thumb_path,''))=''",
            (url, int(time.time()), aid),
        )
        db.commit()
        filled += 1
        dl = download_avatar(aid, url)
        print(f'  [hit ] {name} -> {hit_name} ({filled}) {dl}', flush=True)

    print(f'[done] {"dry " if args.dry else ""}命中 {filled}，用时 {time.time() - t0:.0f}s', flush=True)
    left = c.execute("select count(*) from jp_actors where trim(coalesce(thumb_path,''))=''").fetchone()[0]
    print(f'[done] 仍无头像源 {left} 位', flush=True)
    db.close()


if __name__ == '__main__':
    main()
