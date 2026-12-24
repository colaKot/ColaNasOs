'use strict';
/**
 * README 截图素材生成：把 site/assets/shots 的原始 webp 套上窗口卡片，输出 docs/readme/shots/*.jpg。
 * 用法：node tool/readme/build-shots.js
 */
const fs = require('node:fs');
const path = require('node:path');
const { createCanvas, loadImage, GlobalFonts } = require('@napi-rs/canvas');

const root = path.join(__dirname, '..', '..');
const srcDir = path.join(root, 'site', 'assets', 'shots');
const outDir = path.join(root, 'docs', 'readme', 'shots');

const FONT = 'Microsoft YaHei UI';
for (const f of ['msyh.ttc', 'msyhbd.ttc']) {
  const p = path.join(process.env.WINDIR || 'C:\\Windows', 'Fonts', f);
  if (fs.existsSync(p)) {
    try {
      GlobalFonts.registerFromPath(p, FONT);
    } catch {
      /* 系统字体已可用时忽略 */
    }
  }
}

const shots = [
  ['home', '工作台首页'],
  ['photo-timeline', '相册 · 时间轴'],
  ['photo-journey', '相册 · 旅程回放'],
  ['video', '影视库'],
  ['discover', '发现 · 影视榜单与筛选'],
  ['music', '音乐 · 歌单'],
  ['blog', '播客 · AI 新闻'],
  ['settings-appearance', '设置 · 外观（5 布局 × 4 风格）'],
  ['monitor', '监控'],
  ['files', '文件'],
];

const W = 1200;
const PAD = 12;
const BAR = 42;
const RADIUS = 18;

function roundRect(ctx, x, y, w, h, r) {
  ctx.beginPath();
  ctx.moveTo(x + r, y);
  ctx.arcTo(x + w, y, x + w, y + h, r);
  ctx.arcTo(x + w, y + h, x, y + h, r);
  ctx.arcTo(x, y + h, x, y, r);
  ctx.arcTo(x, y, x + w, y, r);
  ctx.closePath();
}

async function main() {
  fs.mkdirSync(outDir, { recursive: true });
  for (const [name, title] of shots) {
    const file = path.join(srcDir, `${name}.webp`);
    if (!fs.existsSync(file)) {
      console.warn(`skip ${name}: missing`);
      continue;
    }
    const img = await loadImage(file);
    const innerW = W - PAD * 2;
    const innerH = Math.round((innerW * img.height) / img.width);
    const cardH = BAR + innerH;
    const H = PAD * 2 + cardH;

    const canvas = createCanvas(W, H);
    const ctx = canvas.getContext('2d');
    ctx.fillStyle = '#eef2fa';
    ctx.fillRect(0, 0, W, H);

    // 窗口卡片（轻微投影）
    ctx.save();
    ctx.shadowColor = 'rgba(24, 44, 94, 0.12)';
    ctx.shadowBlur = 22;
    ctx.shadowOffsetY = 8;
    ctx.fillStyle = '#ffffff';
    roundRect(ctx, PAD, PAD, innerW, cardH, RADIUS);
    ctx.fill();
    ctx.restore();

    ctx.save();
    roundRect(ctx, PAD, PAD, innerW, cardH, RADIUS);
    ctx.clip();
    // 顶栏
    ctx.fillStyle = '#f7f9fd';
    ctx.fillRect(PAD, PAD, innerW, BAR);
    ctx.fillStyle = '#e3e8f2';
    ctx.fillRect(PAD, PAD + BAR - 1, innerW, 1);
    const dots = ['#ff5f57', '#febc2e', '#28c840'];
    dots.forEach((c, i) => {
      ctx.beginPath();
      ctx.fillStyle = c;
      ctx.arc(PAD + 24 + i * 20, PAD + BAR / 2, 5.5, 0, Math.PI * 2);
      ctx.fill();
    });
    ctx.fillStyle = '#5f6b7e';
    ctx.font = `500 15px "${FONT}"`;
    ctx.textBaseline = 'middle';
    ctx.fillText(`ColaNasOs — ${title}`, PAD + 90, PAD + BAR / 2 + 1);
    // 截图
    ctx.drawImage(img, PAD, PAD + BAR, innerW, innerH);
    ctx.restore();

    // 描边
    ctx.strokeStyle = '#d8e0ee';
    ctx.lineWidth = 1;
    roundRect(ctx, PAD + 0.5, PAD + 0.5, innerW - 1, cardH - 1, RADIUS);
    ctx.stroke();

    const out = path.join(outDir, `${name}.jpg`);
    fs.writeFileSync(out, await canvas.encode('jpeg', 86));
    console.log(`${name}.jpg  ${W}x${H}  ${(fs.statSync(out).size / 1024).toFixed(0)} KB`);
  }
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});