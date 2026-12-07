import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';

import { wavLooksLikeSpeech } from '../kernel/tts/engine';

/** 造一个 16-bit 单声道 wav；pcm 由回调逐样本给出 */
function makeWav(file: string, samples: number, at: (i: number) => number): void {
  const data = Buffer.alloc(samples * 2);
  for (let i = 0; i < samples; i += 1) {
    const v = Math.max(-1, Math.min(1, at(i)));
    data.writeInt16LE(Math.round(v * 32767), i * 2);
  }
  const head = Buffer.alloc(44);
  head.write('RIFF', 0, 'ascii');
  head.writeUInt32LE(36 + data.length, 4);
  head.write('WAVE', 8, 'ascii');
  head.write('fmt ', 12, 'ascii');
  head.writeUInt32LE(16, 16);
  head.writeUInt16LE(1, 20); // pcm
  head.writeUInt16LE(1, 22); // mono
  head.writeUInt32LE(24000, 24);
  head.writeUInt32LE(24000 * 2, 28);
  head.writeUInt16LE(2, 32);
  head.writeUInt16LE(16, 34);
  head.write('data', 36, 'ascii');
  head.writeUInt32LE(data.length, 40);
  fs.writeFileSync(file, Buffer.concat([head, data]));
}

test('wavLooksLikeSpeech 认正常语音', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'tts-wav-'));
  const file = path.join(dir, 'ok.wav');
  // 振幅 0.3 的 220Hz 正弦，无直流偏置
  makeWav(file, 24000, (i) => 0.3 * Math.sin((2 * Math.PI * 220 * i) / 24000));
  assert.equal(wavLooksLikeSpeech(file), true);
  fs.rmSync(dir, { recursive: true, force: true });
});

test('wavLooksLikeSpeech 拒饱和噪声', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'tts-wav-'));
  const file = path.join(dir, 'noise.wav');
  // 实测坏输出的特征：样本贴满 ±1 且有直流偏置
  makeWav(file, 24000, (i) => (i % 3 === 0 ? -0.99 : 0.98));
  assert.equal(wavLooksLikeSpeech(file), false);
  fs.rmSync(dir, { recursive: true, force: true });
});

test('wavLooksLikeSpeech 拒过短与坏文件', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'tts-wav-'));
  const tiny = path.join(dir, 'tiny.wav');
  makeWav(tiny, 1000, () => 0.1);
  assert.equal(wavLooksLikeSpeech(tiny), false);

  const bad = path.join(dir, 'bad.wav');
  fs.writeFileSync(bad, Buffer.from('not a wav'));
  assert.equal(wavLooksLikeSpeech(bad), false);
  fs.rmSync(dir, { recursive: true, force: true });
});
