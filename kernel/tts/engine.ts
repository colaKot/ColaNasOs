import { spawn, type ChildProcessWithoutNullStreams } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { resolveTtsPaths } from './paths';

/**
 * Qwen3-TTS（GGUF）本地合成引擎 —— 直接调用 llama.cpp 的 `llama-tts`。
 *
 * 为什么是「逐块起进程」而不是常驻服务：
 *   `llama-tts` 是一次性 CLI（llama.cpp 的 tools/tts 演示工具），没有 server 模式。
 *   每块加载一次模型约 3~6 秒（Vulkan 首次还要编译着色器），所以块不能切太小：
 *   实测 300 字左右一块，加载开销摊薄到 15% 以内。
 *
 * 为什么不保留 python sidecar：
 *   旧的 Kokoro 方案必须走 python（中文 G2P 只有 misaki 能用），顺带把 300MB 的
 *   python 运行时塞进了安装包。GGUF 方案是纯二进制调用，Node 直接 spawn 就够，
 *   python 运行时可以整个删掉。
 *
 * 实测（Ryzen 7 7840HS / Radeon 780M，Q4_K_M，-ngl 99）：1.2~1.46x 实时。
 * 首批运行会慢一截，那是 Vulkan 着色器编译，之后走缓存。
 */

export interface TtsEngineOptions {
  binPath: string;
  modelPath: string;
  mmprojPath: string;
  ffmpeg: string;
  /** 中间产物目录（每块一个 wav） */
  workDir: string;
  /** 放预热标记的目录 */
  cacheDir: string;
  /** GPU 卸载层数，99 = 全卸载；0 = 纯 CPU */
  ngl?: number;
  threads?: number;
  /** 每块字数上限 */
  chunkChars?: number;
  lang?: string;
  log?: (level: 'debug' | 'info' | 'warn' | 'error', message: string) => void;
}

/**
 * 模型原生语速偏快：实测 `speed=1` 把 7641 字稿件念成 1105.9 秒，
 * 约 348 汉字/分钟，明显快于中文新闻播报常见的 270~290。
 * 这里校准基准 —— UI 上的 1.0 仍是「正常」，只是落到 ffmpeg atempo 时整体放慢；
 * 相对倍速关系不变（1.2 依旧比 1.0 快 20%），已保存的 speed=1 配置不用迁移。
 * atempo 单滤镜有效区间 0.5~2，校准后一并夹住。
 */
export const TEMPO_CALIBRATION = 0.8;

/** UI 倍速 → 实际 ffmpeg atempo；非法值按 1.0（正常速）处理 */
export function effectiveTempo(speed: number): number {
  const raw = Number.isFinite(speed) ? Math.max(0.5, Math.min(speed, 2)) : 1;
  return Math.max(0.5, Math.min(raw * TEMPO_CALIBRATION, 2));
}

export interface SynthParams {
  text: string;
  /** 参考音色文件（24kHz 单声道 wav 最佳） */
  voicePath: string;
  /** 1 = 正常速（已按 TEMPO_CALIBRATION 校准）；0.5~2 之间，用 ffmpeg atempo 实现 */
  speed: number;
  wav: string;
  mp3?: string;
  mp3Bitrate?: string;
  onProgress?: (done: number, total: number) => void;
  /** 中止信号：切换页面 / 服务关闭时用 */
  isCancelled?: () => boolean;
}

export interface SynthResult {
  durationSec: number;
  sampleRate: number;
  parts: number;
  han: number;
  wav: string;
  wavBytes: number;
  mp3: string | null;
  mp3Bytes: number;
}

const SAMPLE_RATE = 24000;
const BYTES_PER_SEC = SAMPLE_RATE * 2; // 16-bit 单声道
/** 声码器帧率：Qwen3-TTS-**12Hz** 系列每帧 2000 采样点（24000 / 12） */
const FRAME_RATE = 12;
const GAP_SEC = 0.18;
/** 段落之间（AI 新闻里就是「换一条新闻」）的静音：比块间停顿长，听感上是明确的分条 */
const PARA_GAP_SEC = 0.45;
const CHUNK_TIMEOUT_MS = 10 * 60 * 1000;

/**
 * 落 mp3 时统一提响度：TTS 原始 PCM 实测 -22.4 LUFS / 真峰值 -3.1 dBFS，
 * 比播客通行的 -16 LUFS 低 6 dB 多，用户反馈「声音太小」。
 * volume=2.0 = +6 dB；峰值余量只有 3 dB，靠 alimiter 压在 -2 dBFS 防削波
 * （level=false 不做自动补增益；留 1 dB 给 mp3 编码 overshoot，实测 TP ≈ -1.2 dBFS）。
 * 增益放在编码这一步而不是 wav 拼接那步：mp3 仍只编码一次，音质与原来一致；
 * 后处理已生成的 mp3 会多一次有损编码，不做。TTS 语音 LRA 仅 3 LU，限幅无听感副作用。
 */
const MP3_LOUDNESS_FILTER = 'volume=2.0,alimiter=limit=0.79:level=false';

const HAN = /[\u4e00-\u9fff]/g;

/**
 * `llama-tts` 的 `-n` 实际默认是 **512 帧**，虽然它的 `--help` 写着 `-1 = infinity`。
 *
 * 512 帧 × 12Hz = 42.67 秒，中文约 200 字。**超过这个长度的部分不会报错，直接不出声**
 * —— 表现就是「朗读吞字」：一句话念到一半没了，后面的整段被跳过，日志和退出码都正常。
 * 实测（同一段 276 字新闻）：不传 `-n` 只生成 512 帧（只念完 3/4），传 `-n 4096` 生成
 * 707 帧（完整）。所以每块必须显式给足上限。
 *
 * 3.6 帧/字是实测 2.43~2.54 再放 40% 余量：估算偏大没有副作用（模型念完自然停，
 * 不会多说话），估小就会真丢字。
 */
const FRAMES_PER_CHAR = 3.6;
const MAX_PREDICT = 8192;

export function predictFrames(text: string): number {
  const n = Math.ceil([...text].length * FRAMES_PER_CHAR);
  return Math.max(96, Math.min(n, MAX_PREDICT));
}

/**
 * 命中上限时把一块对半切开重合成：优先切在句末，其次逗号，最后硬切。
 * 两头都太短（< 8 字）就不切，交给调用方接受结果。
 */
export function halveForRetry(text: string): [string, string] | null {
  const mid = Math.floor([...text].length / 2);
  const chars = [...text];
  const marks = ['。', '！', '？', '；', '!', '?', ';', '\n', '，', '、', ',', ' '];
  for (const m of marks) {
    let best = -1;
    for (let i = Math.max(0, mid - 80); i <= Math.min(chars.length - 1, mid + 80); i += 1) {
      if (chars[i] === m && (best < 0 || Math.abs(i - mid) < Math.abs(best - mid))) best = i;
    }
    if (best >= 8 && best <= chars.length - 9) {
      return [
        chars
          .slice(0, best + 1)
          .join('')
          .trim(),
        chars
          .slice(best + 1)
          .join('')
          .trim(),
      ];
    }
  }
  if (chars.length < 40) return null;
  return [chars.slice(0, mid).join('').trim(), chars.slice(mid).join('').trim()];
}

export function hanCount(s: string): number {
  return (s.match(HAN) || []).length;
}

/**
 * 合成失败时的切分（与「顶到帧上限」的 `halveForRetry` 不同）。
 *
 * llama-tts 对个别文本会直接失败：`clip_encode: code out of range` /
 * `step_gen failed at frame 0/71`，退出码 1，一句也念不出来。实测同一段文字
 * 切开后都能正常合成（2026-12-06：32 字的句子失败，按逗号切成 15 + 16 字都成功）。
 *
 * 切法按「听起来自然」优先：
 *   1. 先按句末标点切句（一句一块，块间本来就是停顿，听感损失最小）；
 *   2. 只有一句时按逗号 / 顿号切；
 *   3. 连标点都没有才硬切两半（每半至少 5 字，否则放弃）。
 * 盲目对半切会得到一堆 5~10 字的碎片，每片前后都垫静音，听起来一顿一顿的。
 */
export function splitForFailureRetry(text: string): string[] | null {
  const clean = String(text || '').trim();
  if (!clean) return null;

  const sentences = clean.match(/[^。！？!?；;\n]+[。！？!?；;\n]?/g);
  if (sentences) {
    const parts = sentences.map((s) => s.trim()).filter((s) => s.length >= 2);
    if (parts.length >= 2) return parts;
  }

  if (/[，,、：:]/.test(clean)) {
    const parts = clean
      .split(/(?<=[，,、：:])/)
      .map((s) => s.trim())
      .filter((s) => s.length >= 2);
    if (parts.length >= 2) return parts;
  }

  const chars = [...clean];
  if (chars.length < 10) return null;
  const mid = Math.floor(chars.length / 2);
  const left = chars.slice(0, mid).join('').trim();
  const right = chars.slice(mid).join('').trim();
  if (left.length < 5 || right.length < 5) return null;
  return [left, right];
}

/**
 * 切块：按句末标点切，攒到 limit 字；过长的句子再按逗号切，最后硬切。
 * 不切块的后果不是慢，而是**质量差**：一条 2000 字的 prompt 会让模型越读越飘。
 */
export function splitText(text: string, limit = 300): string[] {
  const clean = text
    .replace(/[ \t\r\f\v]+/g, ' ')
    .replace(/\s*\n+\s*/g, '\n')
    .trim();
  if (!clean) return [];

  const sentences: string[] = [];
  let buf = '';
  for (const ch of clean) {
    buf += ch;
    if ('。！？!?；;\n'.includes(ch)) {
      sentences.push(buf);
      buf = '';
    }
  }
  if (buf.trim()) sentences.push(buf);

  const pieces: string[] = [];
  for (const raw of sentences) {
    let s = raw.trim();
    while (s.length > limit) {
      let cut = -1;
      for (const c of '，,、：: ') {
        cut = Math.max(cut, s.lastIndexOf(c, limit));
      }
      cut = cut > limit * 0.5 ? cut + 1 : limit;
      pieces.push(s.slice(0, cut).trim());
      s = s.slice(cut).trim();
    }
    if (s) pieces.push(s);
  }

  // 合并过短的块：每块都要付一次模型加载，碎块最亏
  const merged: string[] = [];
  let cur = '';
  for (const p of pieces) {
    if (cur && cur.length + p.length > limit) {
      merged.push(cur);
      cur = p;
    } else {
      cur += p;
    }
  }
  if (cur) merged.push(cur);
  return merged.filter((p) => p.trim().length > 0);
}

/**
 * 按「段 → 块」两级切分：先按空行分段，再在每段内部切块。
 *
 * AI 新闻稿件是一段一条（`renderScript` 每条 push 一个段落），段与段之间
 * **绝不合并**：否则两条新闻会被并进同一个 300 字块，模型一口气念两条、
 * 条目分界消失，听感上就是「播到一半断流」。段内仍按句末标点切，不会丢字。
 */
export function splitParagraphs(text: string, limit = 300): string[][] {
  const clean = String(text || '')
    .replace(/\r\n?/g, '\n')
    .trim();
  if (!clean) return [];
  return clean
    .split(/\n{2,}/)
    .map((p) => splitText(p, limit))
    .filter((chunks) => chunks.length > 0);
}

/** 读 wav 的 data 块位置与长度：比 ffprobe 快，也不用依赖 ffprobe 是否随包 */
function wavDataRange(file: string): { off: number; len: number } {
  const fd = fs.openSync(file, 'r');
  try {
    const head = Buffer.alloc(12);
    fs.readSync(fd, head, 0, 12, 0);
    if (head.toString('ascii', 0, 4) !== 'RIFF') throw new Error(`不是 wav：${file}`);
    const size = fs.statSync(file).size;
    let off = 12;
    while (off + 8 <= size) {
      const hdr = Buffer.alloc(8);
      fs.readSync(fd, hdr, 0, 8, off);
      const id = hdr.toString('ascii', 0, 4);
      const len = hdr.readUInt32LE(4);
      if (id === 'data') return { off: off + 8, len: Math.min(len, size - off - 8) };
      off += 8 + len + (len % 2);
    }
    throw new Error(`wav 里没有 data 块：${file}`);
  } finally {
    fs.closeSync(fd);
  }
}

/** 读 wav 的 data 块大小 */
function wavDataBytes(file: string): number {
  return wavDataRange(file).len;
}

/**
 * 判「这段 wav 里确实有语音」。
 *
 * 起因：Vulkan 后端坏掉时，llama-tts **退出码仍是 0、wav 也照样写出来**，
 * 只是内容是饱和噪声（实测 DC -0.84、flat factor 101、RMS -0.8dB、样本几乎贴满 ±1）。
 * 上层只看退出码，于是连续三期播客全被静默收下。
 * 这里只看两个特征——直流偏置、满幅样本占比；正常语音分别是 0.005 和 0。
 * 抽样上限 8 MB（约 3 分钟 24 kHz 单声道），长块不会整块读进内存。
 */
export function wavLooksLikeSpeech(file: string): boolean {
  let range: { off: number; len: number };
  try {
    range = wavDataRange(file);
  } catch {
    return false;
  }
  const { off, len } = range;

  if (len < 4800) return false; // 不足 0.1s，肯定不是一句完整的话
  const fd = fs.openSync(file, 'r');
  try {
    const want = Math.min(len, 8 * 1024 * 1024);
    const buf = Buffer.alloc(want - (want % 2));
    fs.readSync(fd, buf, 0, buf.length, off);
    const n = buf.length / 2;
    let sum = 0;
    let hot = 0;
    for (let i = 0; i < buf.length; i += 2) {
      const v = buf.readInt16LE(i) / 32768;
      sum += v;
      if (v > 0.98 || v < -0.98) hot += 1;
    }
    return Math.abs(sum / n) <= 0.05 && hot / n <= 0.2;
  } finally {
    fs.closeSync(fd);
  }
}

/**
 * llama-tts 子进程的环境变量。
 *
 * 2026-12-07 实测（780M / 驱动 32.0.32029.2010）确认：**问题不在 `-ngl`**。
 * `-ngl 0` 之后 Vulkan 后端照样初始化，推理 state 仍会发散 —— 模型不触发 EOS、
 * 一路生成到 `-n` 上限，声码器把发散隐变量解码成饱和噪声，而退出码是 0。
 * 唯一干净的修法是**不给它 Vulkan 设备**：`GGML_VK_VISIBLE_DEVICES=` 置空后，
 * 同一份模型、同一段文本自然 EOS（DC 0.005 / flat 0 / RMS -23dB）。
 * AMD 修好驱动后可用 `COLANAS_TTS_VULKAN=1` 重新打开 GPU 合成。
 */
function ttsEnv(): NodeJS.ProcessEnv {
  if (process.env.COLANAS_TTS_VULKAN === '1') return process.env;
  return { ...process.env, GGML_VK_VISIBLE_DEVICES: '' };
}

function exec(
  cmd: string,
  args: string[],
  onSpawn?: (p: ChildProcessWithoutNullStreams) => void,
  env?: NodeJS.ProcessEnv,
): Promise<{ code: number; stdout: string; stderr: string }> {
  return new Promise((resolve, reject) => {
    const p = spawn(cmd, args, { windowsHide: true, env: env ?? process.env });
    onSpawn?.(p);
    let stdout = '';
    let stderr = '';
    const timer = setTimeout(() => {
      p.kill('SIGKILL');
      stderr += `\n[超时 ${CHUNK_TIMEOUT_MS / 1000}s，已强制结束]`;
    }, CHUNK_TIMEOUT_MS);
    p.stdout?.on('data', (d: Buffer) => {
      stdout += d.toString();
      if (stdout.length > 200_000) stdout = stdout.slice(-100_000);
    });
    p.stderr?.on('data', (d: Buffer) => {
      stderr += d.toString();
      if (stderr.length > 200_000) stderr = stderr.slice(-100_000);
    });
    p.on('error', (e) => {
      clearTimeout(timer);
      reject(e);
    });
    p.on('close', (code) => {
      clearTimeout(timer);
      resolve({ code: code ?? -1, stdout, stderr });
    });
  });
}

export class TtsEngine {
  private child: ChildProcessWithoutNullStreams | null = null;
  private closed = false;
  /**
   * GPU 合成失败后本进程内固定走 CPU。
   *
   * 2026-12-04 实测（780M / 驱动 32.0.32029.2010）：同一份二进制与模型，`-ngl 99`
   * 在 `clip_encode` 报 `code0 out of range (-1519xx, vocab 3072)` 并直接失败；
   * 换模型、换音色都复现，属于 Vulkan 路径的问题而不是数据问题。
   * 2026-12-07 补：只把 `-ngl` 降到 0 **并不能**绕开这个坑 —— Vulkan 后端照样加载，
   * 推理 state 仍会发散，只是从「退出码 1」变成「退出码 0 + 饱和噪声」。真正的隔离
   * 见 `ttsEnv()`（默认不给 Vulkan 设备）。这里保留失败后重试一次的兜底。
   */
  private cpuOnly = false;

  constructor(private opts: TtsEngineOptions) {}

  /**
   * 一键下载完成后重新解析路径。
   *
   * `getTts()` 是进程级单例：第一次进页面时模型往往还没下，`modelPath` 会是空串。
   * 不刷新的话，下载完了引擎仍报「缺模型」，必须重启服务才能用 —— 这与「下完就能用」相悖。
   * 只在解析出**非空**路径时覆盖，避免临时解析失败把本来能用的引擎弄坏；
   * 文件被删时 status() 的 existsSync 仍会如实报错。
   */
  refreshPaths(): void {
    const p = resolveTtsPaths();
    if (p.bin) this.opts.binPath = p.bin;
    if (p.model) this.opts.modelPath = p.model;
    if (p.mmproj) this.opts.mmprojPath = p.mmproj;
    if (p.ffmpeg) this.opts.ffmpeg = p.ffmpeg;
  }

  /** 只在真正要用的时候才判缺失，启动阶段不报错（模型是可选下载项） */
  status(): { available: boolean; reason?: string } {
    if (this.closed) return { available: false, reason: '引擎已停止' };
    if (process.env.COLANAS_TTS_DISABLED === '1') {
      return { available: false, reason: '已被 COLANAS_TTS_DISABLED=1 关闭' };
    }
    const miss: string[] = [];
    if (!fs.existsSync(this.opts.binPath)) miss.push(`llama-tts（${this.opts.binPath}）`);
    if (!fs.existsSync(this.opts.modelPath)) miss.push(`talker 模型（${this.opts.modelPath}）`);
    if (!fs.existsSync(this.opts.mmprojPath)) miss.push(`mmproj（${this.opts.mmprojPath}）`);
    if (miss.length) {
      // 装机版没有 npm，但页面上有一键下载；源码用户也可以继续用脚本
      const how = '请点页面上的「一键下载」（源码用户也可执行 npm run tts:model）';
      return {
        available: false,
        reason: `缺少 ${miss.join('、')}；${how}`,
      };
    }
    return { available: true };
  }

  private get chunkChars(): number {
    const n = Number(process.env.COLANAS_TTS_CHUNK || this.opts.chunkChars || 300);
    return Number.isFinite(n) ? Math.max(80, Math.min(n, 1200)) : 300;
  }

  /** GPU 合成是否允许（默认关，见 ttsEnv 注释；`COLANAS_TTS_VULKAN=1` 打开） */
  private get vulkanEnabled(): boolean {
    return process.env.COLANAS_TTS_VULKAN === '1';
  }

  private get ngl(): number {
    if (!this.vulkanEnabled) return 0;
    const n = Number(process.env.COLANAS_TTS_NGL ?? this.opts.ngl ?? 99);
    return Number.isFinite(n) ? n : 99;
  }

  private get threads(): number {
    const n = Number(process.env.COLANAS_TTS_THREADS ?? this.opts.threads ?? 8);
    return Number.isFinite(n) && n > 0 ? n : 8;
  }

  /** 合成一块；GPU 失败时自动切 CPU 重试一次（见 cpuOnly 注释） */
  private async synthChunk(
    text: string,
    voicePath: string,
    outWav: string,
    maxFrames?: number,
  ): Promise<void> {
    const argsFor = (ngl: number): string[] => [
      '-m',
      this.opts.modelPath,
      '-mm',
      this.opts.mmprojPath,
      '-p',
      text,
      '--tts-lang',
      this.opts.lang || 'zh',
      '--tts-speaker-file',
      voicePath,
      '-ngl',
      String(ngl),
      '-t',
      String(this.threads),
      // 不给 -n 会被工具内部的 512 帧默认值截断（见 predictFrames 注释）
      '-n',
      String(maxFrames && maxFrames > 0 ? maxFrames : predictFrames(text)),
      '-o',
      outWav,
    ];
    const run = async (ngl: number) => {
      const r = await exec(
        this.opts.binPath,
        argsFor(ngl),
        (p) => {
          this.child = p;
        },
        ttsEnv(),
      );
      this.child = null;
      return r;
    };

    /**
     * 退出码 0 不等于合成成功：Vulkan 后端坏掉时会写出饱和噪声并把 0
     * 返回给上层，所以这里连输出内容一起验（见 wavLooksLikeSpeech）。
     */
    const flaw = (r: { code: number }): string | null => {
      if (r.code !== 0) return `退出码 ${r.code}`;
      if (!fs.existsSync(outWav)) return '没有输出文件';
      return wavLooksLikeSpeech(outWav) ? null : '输出是噪声（直流偏置/满幅异常）';
    };

    let r = await run(this.cpuOnly ? 0 : this.ngl);
    let why = flaw(r);
    if (why && !this.cpuOnly) {
      const tail = (r.stderr || r.stdout || '').split('\n').filter(Boolean).slice(-4).join('\n');
      this.cpuOnly = true;
      this.opts.log?.('warn', `[tts] GPU 合成失败（${why}），已切到 CPU：${tail}`);
      fs.rmSync(outWav, { force: true });
      r = await run(0);
      why = flaw(r);
    }
    if (why) {
      const tail = (r.stderr || r.stdout || '').split('\n').filter(Boolean).slice(-6).join('\n');
      throw new Error(`语音合成失败（${why}）：${tail || '没有输出'}`);
    }
  }

  /**
   * 合成一块并**验证没被截断**：生成帧数顶到 `-n` 上限，说明后面还有文字没念，
   * 对半切开重来（最多 3 层）。正常情况下零成本，只多读一次 wav 头。
   *
   * 另外兜住「这一块根本合不出来」：llama-tts 对个别文字会直接退出码 1
   * （clip_encode / step_gen failed），同一段切开后每一半都能正常合成。
   * 所以失败也往下切一刀重试，最多 4 层；切到不能再切才把错误抛给上层。
   */
  private async synthGuarded(
    text: string,
    voicePath: string,
    dir: string,
    tag: string,
    depth: number,
  ): Promise<{ files: string[]; bytes: number; split: boolean }> {
    const cap = predictFrames(text);
    const out = path.join(dir, `${tag}.wav`);
    try {
      await this.synthChunk(text, voicePath, out, cap);
    } catch (e) {
      const pieces = depth < 5 ? splitForFailureRetry(text) : null;
      if (!pieces) {
        const raw = String((e as Error)?.message || e);
        throw new Error(`${raw}（文本：${text.slice(0, 40)}…）`, { cause: e });
      }
      fs.rmSync(out, { force: true });
      this.opts.log?.(
        'warn',
        `[tts] ${tag} 合成失败（${text.length} 字），切成 ${pieces.length} 段重试：${
          String((e as Error)?.message || e)
            .split('\n')
            .filter(Boolean)
            .slice(-1)[0]
        }`,
      );
      const files: string[] = [];
      let bytes = 0;
      for (let i = 0; i < pieces.length; i += 1) {
        const one = await this.synthGuarded(pieces[i], voicePath, dir, `${tag}_${i}`, depth + 1);
        files.push(...one.files);
        bytes += one.bytes;
      }
      return { files, bytes, split: true };
    }
    const bytes = wavDataBytes(out);
    const frames = (bytes / 2 / SAMPLE_RATE) * FRAME_RATE;
    if (frames >= cap * 0.97 && depth < 3) {
      const half = halveForRetry(text);
      if (half) {
        fs.rmSync(out, { force: true });
        this.opts.log?.('warn', `[tts] ${tag} 顶到 ${cap} 帧上限（${text.length} 字），对半重切`);
        const left = await this.synthGuarded(half[0], voicePath, dir, `${tag}a`, depth + 1);
        const right = await this.synthGuarded(half[1], voicePath, dir, `${tag}b`, depth + 1);
        return {
          files: [...left.files, ...right.files],
          bytes: left.bytes + right.bytes,
          split: true,
        };
      }
    }
    await this.fadeEdges(out);
    return { files: [out], bytes, split: false };
  }

  /** 生成一段纯静音 wav（16-bit 单声道，块间 / 段间拼接用） */
  private async makeSilence(file: string, seconds: number): Promise<void> {
    await exec(this.opts.ffmpeg, [
      '-y',
      '-loglevel',
      'error',
      '-f',
      'lavfi',
      '-i',
      `anullsrc=r=${SAMPLE_RATE}:cl=mono`,
      '-t',
      String(seconds),
      '-ar',
      String(SAMPLE_RATE),
      '-ac',
      '1',
      '-c:a',
      'pcm_s16le',
      file,
    ]);
  }

  /**
   * 块首尾各 12ms 淡入淡出。
   *
   * 模型每块的第一个 / 最后一个采样都不落在零点，直接硬拼（中间只垫 0.18s 静音）
   * 会在每个块的交界处留下一声「咔」—— 用户反馈「播客段与段之间有个小噪音」。
   * 这里只改块的首尾包络，不改内容与时长；失败就保持原样，不能因此让整期合成挂掉。
   */
  private async fadeEdges(file: string): Promise<void> {
    const tmp = `${file}.fade.wav`;
    const r = await exec(this.opts.ffmpeg, [
      '-y',
      '-loglevel',
      'error',
      '-i',
      file,
      // areverse 之后再淡入 = 在原音频末尾做淡出，不用先算时长
      '-af',
      'afade=t=in:st=0:d=0.012,areverse,afade=t=in:st=0:d=0.012,areverse',
      '-ar',
      String(SAMPLE_RATE),
      '-ac',
      '1',
      '-c:a',
      'pcm_s16le',
      tmp,
    ]);
    if (r.code !== 0 || !fs.existsSync(tmp)) {
      fs.rmSync(tmp, { force: true });
      this.opts.log?.(
        'warn',
        `[tts] 块首尾淡入淡出失败，保持原样：${(r.stderr || '').slice(-200)}`,
      );
      return;
    }
    fs.rmSync(file, { force: true });
    fs.renameSync(tmp, file);
  }

  /**
   * 完整合成：切块 → 逐块推理 → 拼静音 → 倍速 → 落 wav（可选 mp3）。
   * 进度按「块」回调，前端拿来做进度条。
   */
  async synth(p: SynthParams): Promise<SynthResult> {
    const st = this.status();
    if (!st.available) throw new Error(st.reason || '语音合成不可用');
    if (!fs.existsSync(p.voicePath)) throw new Error(`参考音色不存在：${p.voicePath}`);

    const text = String(p.text || '').trim();
    if (!text) throw new Error('text 不能为空');
    if (!path.isAbsolute(p.wav)) throw new Error('wav 必须是绝对路径');

    // 段 → 块两级切分：段（AI 新闻里就是一条新闻）之间不合并，段尾换成更长的静音。
    const plan: Array<{ text: string; paraEnd: boolean }> = [];
    for (const para of splitParagraphs(text, this.chunkChars)) {
      para.forEach((chunk, i) => plan.push({ text: chunk, paraEnd: i === para.length - 1 }));
    }
    if (!plan.length) throw new Error('没有可合成的文本');

    fs.mkdirSync(path.dirname(p.wav), { recursive: true });
    const partDir = path.join(this.opts.workDir, `p-${Date.now()}`);
    fs.mkdirSync(partDir, { recursive: true });

    const parts: string[] = [];
    /** 与 parts 一一对应：每块后面补哪种静音（段尾长、段内短） */
    const gapAfter: string[] = [];
    let pcmBytes = 0;
    try {
      // 块间补静音：模型自带的首尾留白不足，直接拼会黏在一起
      const silence = path.join(partDir, '_gap.wav');
      const paraSilence = path.join(partDir, '_pgap.wav');
      await this.makeSilence(silence, GAP_SEC);
      await this.makeSilence(paraSilence, PARA_GAP_SEC);

      for (let i = 0; i < plan.length; i += 1) {
        if (this.closed || p.isCancelled?.()) throw new Error('已取消');
        const tag = `part${String(i).padStart(4, '0')}`;
        const one = await this.synthGuarded(plan[i].text, p.voicePath, partDir, tag, 0);
        // 对半重切时一块会产出多个文件：只有最后一个文件算这一块的结尾
        one.files.forEach((f, j) => {
          parts.push(f);
          const last = j === one.files.length - 1;
          gapAfter.push(last && plan[i].paraEnd ? paraSilence : silence);
        });
        pcmBytes += one.bytes;
        p.onProgress?.(i + 1, plan.length);
        this.opts.log?.(
          'debug',
          `[tts] ${i + 1}/${plan.length} ${plan[i].text.length} 字` +
            `${plan[i].paraEnd ? '（段尾）' : ''}${one.split ? '（顶到上限，已对半重切）' : ''}`,
        );
      }

      const listFile = path.join(partDir, 'concat.txt');
      const lines: string[] = [];
      for (let i = 0; i < parts.length; i += 1) {
        lines.push(`file '${parts[i].replace(/\\/g, '/')}'`);
        lines.push(`file '${gapAfter[i].replace(/\\/g, '/')}'`);
      }
      fs.writeFileSync(listFile, lines.join('\n'), 'utf8');

      const speed = effectiveTempo(p.speed);
      const filters: string[] = [];
      if (Math.abs(speed - 1) > 0.01) filters.push(`atempo=${speed.toFixed(3)}`);

      const wavArgs = [
        '-y',
        '-loglevel',
        'error',
        '-f',
        'concat',
        '-safe',
        '0',
        '-i',
        listFile,
        ...(filters.length ? ['-filter:a', filters.join(',')] : []),
        '-ar',
        String(SAMPLE_RATE),
        '-ac',
        '1',
        '-c:a',
        'pcm_s16le',
        p.wav,
      ];
      const rw = await exec(this.opts.ffmpeg, wavArgs);
      if (rw.code !== 0) throw new Error(`拼接失败：${(rw.stderr || '').slice(-400)}`);

      const durationSec = pcmBytes / BYTES_PER_SEC / speed;

      let mp3: string | null = null;
      let mp3Bytes = 0;
      if (p.mp3) {
        fs.mkdirSync(path.dirname(p.mp3), { recursive: true });
        const bitrate = p.mp3Bitrate || 'q2';
        const enc = bitrate.endsWith('k')
          ? ['-codec:a', 'libmp3lame', '-b:a', bitrate]
          : ['-codec:a', 'libmp3lame', '-qscale:a', bitrate.replace(/^q/, '')];
        const rm = await exec(this.opts.ffmpeg, [
          '-y',
          '-loglevel',
          'error',
          '-i',
          p.wav,
          '-af',
          MP3_LOUDNESS_FILTER,
          ...enc,
          p.mp3,
        ]);
        if (rm.code === 0 && fs.existsSync(p.mp3)) {
          mp3 = p.mp3;
          mp3Bytes = fs.statSync(p.mp3).size;
        } else {
          this.opts.log?.('warn', `mp3 转码失败：${(rm.stderr || '').slice(-300)}`);
        }
      }

      return {
        durationSec: Math.round(durationSec * 1000) / 1000,
        sampleRate: SAMPLE_RATE,
        parts: plan.length,
        han: hanCount(text),
        wav: p.wav,
        wavBytes: fs.existsSync(p.wav) ? fs.statSync(p.wav).size : 0,
        mp3,
        mp3Bytes,
      };
    } finally {
      // 分块 wav 只是中间产物：10 分钟节目约 55MB，留着没意义
      fs.rmSync(partDir, { recursive: true, force: true });
    }
  }

  /**
   * 预热：跑一句极短的合成，把 Vulkan 着色器编译和模型读盘的开销挪到用户点「试听」之前。
   * 有标记文件就直接返回，避免每次进页面都白烧十几秒 GPU。
   */
  async warmup(voicePath?: string): Promise<boolean> {
    const st = this.status();
    if (!st.available) return false;
    const marker = path.join(this.opts.cacheDir, '.warm');
    if (fs.existsSync(marker)) return true;
    const voice = (voicePath || '').trim();
    if (!voice || !fs.existsSync(voice)) return false;
    try {
      fs.mkdirSync(this.opts.cacheDir, { recursive: true });
      const tmp = path.join(this.opts.cacheDir, 'warm.wav');
      await this.synthChunk('预热', voice, tmp);
      fs.rmSync(tmp, { force: true });
      fs.writeFileSync(marker, String(Date.now()), 'utf8');
      this.opts.log?.('info', '[tts] 模型预热完成（Vulkan 着色器已缓存）');
      return true;
    } catch (e) {
      this.opts.log?.('warn', `[tts] 预热失败：${String((e as Error).message || e)}`);
      return false;
    }
  }

  async stop(): Promise<void> {
    this.closed = true;
    const c = this.child;
    this.child = null;
    if (c && !c.killed) c.kill();
  }
}
