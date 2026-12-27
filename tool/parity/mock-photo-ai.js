// kernel-diff 用的 photo-ai sidecar mock：NDJSON over stdio，输出确定性结果。
const readline = require('readline');
const path = require('path');

function emb(a, b) {
  const arr = new Array(512).fill(0);
  arr[0] = a;
  arr[1] = b;
  return arr;
}
function send(obj) {
  process.stdout.write(JSON.stringify(obj) + '\n');
}
function gate() {
  return { exit: 'confident', reason: 'top1', score: 0.9, margin: 0.5, scorable: true };
}
function analyze(params) {
  const base = path.basename(String(params?.src || '')).toLowerCase();
  const wantFaces = params?.faces === true;
  const wantScenes = params?.scenes === true;
  const wantEmbed = params?.embed === true;
  const wantOcr = params?.ocr === true;
  const wantActivity = params?.activity === true;
  let faces = [];
  let scenes = [];
  let embedding = [];
  let ocr = null;
  let activity = null;
  if (base === 'ai1.jpg') {
    faces = [
      {
        score: 0.9,
        quality: 80,
        pose: { yaw: 0, roll: 0, iod: 0.2 },
        emb: emb(1, 0),
        box: { left: 10, top: 20, width: 40, height: 50 },
        imgWidth: 1000,
        imgHeight: 1000,
      },
      {
        score: 0.8,
        quality: 60,
        pose: { yaw: 0, roll: 0, iod: 0.1 },
        emb: emb(0.5, 0.5),
        box: { left: 1, top: 1, width: 5, height: 5 },
        imgWidth: 1000,
        imgHeight: 1000,
      },
    ];
    scenes = [{ label: '海滩', score: 0.9 }];
    embedding = emb(1, 0);
    ocr = { text: '票号 999', lines: [] };
    activity = { labels: [{ key: 'swim', label: '游泳', score: 0.6 }], topScore: 0.6, hasActivity: true };
  } else if (base === 'ai2.jpg') {
    faces = [
      {
        score: 0.88,
        quality: 85,
        pose: { yaw: 0.1, roll: 0, iod: 0.2 },
        emb: emb(1, 0.01),
        box: { left: 40, top: 20, width: 40, height: 50 },
        imgWidth: 1000,
        imgHeight: 1000,
      },
    ];
    scenes = [{ label: '山', score: 0.8 }];
    embedding = emb(1, 0.01);
    ocr = { text: '   ', lines: [] };
    activity = { labels: [], topScore: 0, hasActivity: false };
  } else if (base === 'ai3.jpg') {
    faces = [
      {
        score: 0.9,
        quality: 80,
        pose: { yaw: 0, roll: 0, iod: 0.2 },
        emb: emb(0, 1),
        box: { left: 30, top: 30, width: 40, height: 50 },
        imgWidth: 1000,
        imgHeight: 1000,
      },
    ];
    scenes = [{ label: '海滩', score: 0.7 }];
    embedding = emb(0, 1);
    ocr = { text: '锁定图', lines: [] };
    activity = { labels: [{ key: 'swim', label: '游泳', score: 0.6 }], topScore: 0.6, hasActivity: true };
  } else {
    faces = [];
    scenes = [{ label: '默认', score: 0.5 }];
    embedding = emb(0.5, 0.5);
    ocr = { text: '', lines: [] };
    activity = { labels: [], topScore: 0, hasActivity: false };
  }
  return {
    faces: wantFaces ? faces : [],
    scenes: wantScenes ? scenes : [],
    sceneGate: wantScenes ? gate() : null,
    embedding: wantEmbed ? embedding : [],
    ocr: wantOcr ? ocr : null,
    activity: wantActivity ? activity : null,
  };
}
function semantic(params) {
  const raw = String(params?.query ?? '');
  const query = raw.trim();
  if (query.includes('海滩')) {
    return {
      ok: true,
      normalized: query,
      tags: [{ label: '海滩', score: 0.9, hits: 1, from: ['测试'] }],
      unmatched: [],
      components: [{ key: '测试', binding: '海滩', tag: '海滩', via: 'binding' }],
    };
  }
  if (query === '猫') {
    return {
      ok: true,
      normalized: query,
      tags: [{ label: '宠物特写', score: 0.9, hits: 1, from: ['猫'] }],
      unmatched: [],
      components: [{ key: '猫', binding: '宠物特写', tag: '宠物特写', via: 'binding' }],
    };
  }
  return { ok: false, normalized: query, tags: [], unmatched: query ? [query] : [], components: [], reason: 'no_component' };
}

send({ type: 'log', level: 'info', message: 'mock photo-ai ready' });
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  const text = String(line || '').trim();
  if (!text) return;
  let msg;
  try {
    msg = JSON.parse(text);
  } catch {
    send({ type: 'log', level: 'warn', message: 'bad ndjson line' });
    return;
  }
  if (msg.type === 'ping') {
    send({ id: msg.id, ok: true, result: 'pong' });
    return;
  }
  if (msg.type === 'shutdown') {
    send({ id: msg.id, ok: true });
    setTimeout(() => process.exit(0), 5);
    return;
  }
  if (msg.type !== 'invoke') return;
  const params = msg.params || {};
  try {
    let result;
    if (msg.method === 'analyze') result = analyze(params);
    else if (msg.method === 'semantic') result = semantic(params);
    else if (msg.method === 'ocr') {
      result = { text: 'OCR:' + path.basename(String(params.src || '')), lines: [] };
    } else if (msg.method === 'activity') {
      result = { labels: [{ key: 'swim', label: '游泳', score: 0.6 }], topScore: 0.6, hasActivity: true };
    } else if (msg.method === 'phash') {
      result = { hash: '0123456789abcdef' };
    } else if (msg.method === 'stats') {
      result = { version: 'mock', models: true };
    } else {
      send({ id: msg.id, ok: false, error: { code: 'E_UNKNOWN', message: 'unknown method: ' + msg.method } });
      return;
    }
    send({ id: msg.id, ok: true, result });
  } catch (e) {
    send({ id: msg.id, ok: false, error: { code: 'E_MOCK', message: String(e && e.message ? e.message : e) } });
  }
});