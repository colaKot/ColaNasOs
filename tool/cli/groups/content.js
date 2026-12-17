'use strict';

/**
 * 内容 / 相册查询（连接内核 HTTP，只读 scoped token）。
 * 对应原 sidecars/mcp（产品内容）与 src/modules/photo/mcp.ts（相册 HTTP MCP）的 12 个工具。
 */

const http = require('node:http');
const https = require('node:https');
const { URLSearchParams } = require('node:url');

function request(baseUrl, token, method, pathWithQuery, body, timeoutMs = 15_000) {
  const u = new URL(baseUrl.replace(/\/+$/, '') + pathWithQuery);
  const lib = u.protocol === 'https:' ? https : http;
  const payload = body === undefined || body === null ? null : Buffer.from(JSON.stringify(body), 'utf8');
  return new Promise((resolve, reject) => {
    const req = lib.request(
      u,
      {
        method,
        timeout: timeoutMs,
        headers: {
          ...(payload ? { 'content-type': 'application/json', 'content-length': payload.length } : {}),
          ...(token ? { authorization: `Bearer ${token}` } : {}),
        },
      },
      (res) => {
        const chunks = [];
        res.on('data', (c) => chunks.push(c));
        res.on('end', () => {
          const text = Buffer.concat(chunks).toString('utf8');
          let json = null;
          try {
            json = text ? JSON.parse(text) : null;
          } catch {
            /* 非 JSON 原样带回 */
          }
          if (res.statusCode >= 200 && res.statusCode < 300) {
            resolve(json ?? text);
            return;
          }
          const message =
            (json && (json.message || json.error)) || (text ? text.slice(0, 300) : `HTTP ${res.statusCode}`);
          const err = new Error(`HTTP ${res.statusCode} ${u.pathname}: ${typeof message === 'string' ? message : JSON.stringify(message)}`);
          err.status = res.statusCode;
          err.code = res.statusCode === 401 || res.statusCode === 403 ? 'AUTH_FAILED' : 'HTTP_ERROR';
          reject(err);
        });
      },
    );
    req.on('timeout', () => req.destroy(Object.assign(new Error('kernel request timeout'), { code: 'NOT_CONNECTED' })));
    req.on('error', (e) => {
      const err = new Error(`无法连接内核 ${baseUrl}：${e.message}`);
      err.code = 'NOT_CONNECTED';
      reject(err);
    });
    if (payload) req.write(payload);
    req.end();
  });
}

function qs(params) {
  const q = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) {
    if (v !== undefined && v !== null && v !== '') q.set(k, String(v));
  }
  const s = q.toString();
  return s ? `?${s}` : '';
}

/** 由 colanas_core 注入：() => { baseUrl, token }，未配置时抛 NOT_CONFIGURED */
let connectionProvider = () => {
  const e = new Error('未配置内核连接');
  e.code = 'NOT_CONFIGURED';
  throw e;
};
function setConnectionProvider(fn) {
  connectionProvider = fn;
}

async function call(method, path, params = {}, body) {
  const { baseUrl, token } = connectionProvider();
  return request(baseUrl, token, method, path + qs(params), body);
}

function cleanItems(res, extra = {}) {
  const items = Array.isArray(res) ? res : Array.isArray(res && res.items) ? res.items : [];
  return {
    count: items.length,
    items,
    ...(res && res.nextCursor ? { nextCursor: res.nextCursor } : {}),
    ...(res && res.total !== undefined ? { total: res.total } : {}),
    ...(res && res.tags !== undefined ? { tags: res.tags } : {}),
    ...extra,
  };
}

const TOOLS = [
  {
    cli: 'files list',
    legacy: 'files_list',
    group: 'content',
    description: '列出 files 根内某个目录（相对路径），返回名称与是否为目录',
    inputSchema: {
      type: 'object',
      properties: {
        path: { type: 'string', description: '目录相对路径，缺省为根 /' },
        limit: { type: 'integer', minimum: 1, maximum: 200, description: '条数上限，默认 50' },
      },
    },
    handler: (args) => call('GET', '/api/v1/files/list', { path: args.path || '/', limit: args.limit || 50 }),
  },
  {
    cli: 'photo timeline',
    legacy: 'photo_timeline',
    group: 'content',
    description: '相册时间轴（按拍摄时间倒序）',
    inputSchema: {
      type: 'object',
      properties: {
        libraryId: { type: 'string', description: '只看某个相册库' },
        limit: { type: 'integer', minimum: 1, maximum: 200, description: '默认 20' },
      },
    },
    handler: async (args) => {
      const res = await call('GET', '/api/v1/photo/timeline', { libraryId: args.libraryId, limit: args.limit || 20 });
      return cleanItems(res);
    },
  },
  {
    cli: 'photo recent',
    legacy: 'photo_recent',
    group: 'content',
    description: '最近拍摄的照片',
    inputSchema: {
      type: 'object',
      properties: { limit: { type: 'integer', minimum: 1, maximum: 200, description: '默认 30' } },
    },
    handler: async (args) => {
      const res = await call('GET', '/api/v1/photo/timeline', { limit: args.limit || 30 });
      return cleanItems(res);
    },
  },
  {
    cli: 'photo search',
    legacy: 'photo_search',
    group: 'content',
    description: '按关键词 / 时间范围搜索照片',
    inputSchema: {
      type: 'object',
      properties: {
        q: { type: 'string', description: '路径关键词' },
        from: { type: 'integer', description: '起始时间（epoch 秒）' },
        to: { type: 'integer', description: '结束时间（epoch 秒）' },
        libraryId: { type: 'string', description: '只看某个相册库' },
        limit: { type: 'integer', minimum: 1, maximum: 200, description: '默认 30' },
      },
    },
    handler: async (args) => {
      const res = await call('GET', '/api/v1/photo/search', {
        q: args.q,
        from: args.from,
        to: args.to,
        libraryId: args.libraryId,
        limit: args.limit || 30,
      });
      return cleanItems(res);
    },
  },
  {
    cli: 'photo similar',
    legacy: 'photo_similar',
    group: 'content',
    description: '以图搜图：给一张照片找相似照片',
    inputSchema: {
      type: 'object',
      properties: {
        photoId: { type: 'string', description: '源照片 id' },
        limit: { type: 'integer', minimum: 1, maximum: 100, description: '默认 12' },
      },
      required: ['photoId'],
    },
    handler: async (args) => {
      const res = await call('GET', '/api/v1/photo/similar', { id: args.photoId, limit: args.limit || 12 });
      return cleanItems(res);
    },
  },
  {
    cli: 'photo scenes',
    legacy: 'photo_scenes',
    group: 'content',
    description: '场景标签分布，或某个场景下的照片',
    inputSchema: {
      type: 'object',
      properties: {
        label: { type: 'string', description: '场景名；留空返回分布' },
        limit: { type: 'integer', minimum: 1, maximum: 200, description: '默认 30' },
      },
    },
    handler: async (args) => {
      if (!args.label) {
        const res = await call('GET', '/api/v1/photo/scenes/summary', {});
        return { items: (res && res.items) || [] };
      }
      const res = await call('GET', '/api/v1/photo/scenes', { label: args.label, limit: args.limit || 30 });
      return cleanItems(res);
    },
  },
  {
    cli: 'photo faces',
    legacy: 'photo_faces',
    group: 'content',
    description: '人物相册列表（人脸簇）',
    inputSchema: {
      type: 'object',
      properties: { limit: { type: 'integer', minimum: 1, maximum: 200, description: '默认 20' } },
    },
    handler: async (args) => {
      const res = await call('GET', '/api/v1/photo/faces/clusters', { limit: args.limit || 20 });
      return cleanItems(res);
    },
  },
  {
    cli: 'photo stats',
    legacy: 'photo_stats',
    group: 'content',
    description: '照片总量 / 年份分布 / 活跃天数',
    inputSchema: { type: 'object', properties: {} },
    handler: () => call('GET', '/api/v1/photo/stats', {}),
  },
  {
    cli: 'video list',
    legacy: 'video_list',
    group: 'content',
    description: '影视列表（可关键词搜索；series=none 只看影片）',
    inputSchema: {
      type: 'object',
      properties: {
        q: { type: 'string', description: '标题 / 路径关键词' },
        series: { type: 'string', description: 'none = 只看非剧集' },
        limit: { type: 'integer', minimum: 1, maximum: 100, description: '默认 20' },
      },
    },
    handler: (args) => call('GET', '/api/v1/video/list', { q: args.q, series: args.series, limit: args.limit || 20 }),
  },
  {
    cli: 'music list',
    legacy: 'music_list',
    group: 'content',
    description: '音乐曲目列表（可关键词 / 艺术家 / 专辑过滤）',
    inputSchema: {
      type: 'object',
      properties: {
        q: { type: 'string', description: '标题 / 艺术家 / 专辑关键词' },
        artist: { type: 'string', description: '艺术家精确匹配' },
        album: { type: 'string', description: '专辑精确匹配' },
        limit: { type: 'integer', minimum: 1, maximum: 100, description: '默认 20' },
      },
    },
    handler: (args) =>
      call('GET', '/api/v1/music/list', {
        q: args.q,
        artist: args.artist,
        album: args.album,
        limit: args.limit || 20,
      }),
  },
  {
    cli: 'system monitor',
    legacy: 'system_monitor',
    group: 'content',
    description: '整机监控：CPU 采样、内存、磁盘、负载、运行时长',
    inputSchema: { type: 'object', properties: {} },
    handler: () => call('GET', '/api/v1/system/monitor', {}),
  },
  {
    cli: 'libraries',
    legacy: 'media_libraries',
    group: 'content',
    description: '各媒体库概况（相册 / 影视 / 音乐）',
    inputSchema: { type: 'object', properties: {} },
    handler: async () => {
      const [photo, video, music] = await Promise.all([
        call('GET', '/api/v1/photo/libraries', {}),
        call('GET', '/api/v1/video/libraries', {}),
        call('GET', '/api/v1/music/libraries', {}),
      ]);
      return {
        photo: (photo && photo.items) || [],
        video: (video && video.items) || [],
        music: (music && music.items) || [],
      };
    },
  },
];

module.exports = { TOOLS, request, setConnectionProvider };