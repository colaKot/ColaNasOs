import fsp from 'node:fs/promises';
import path from 'node:path';
import { sql } from 'kysely';
import { secured } from '../../../kernel/route';
import type { KernelApi } from '../../../kernel/types';
import type { FastifyInstance, FastifyRequest, FastifyReply } from 'fastify';
import { Err } from '../../../kernel/errors';
import { absoluteInput, filesRoot, isAbsoluteInput, resolveInRoot } from '../files/fs-root';
import {
  newLabelBatchId,
  replaceLabelsFromCaptions,
  listLabelBackups,
  restoreLabelBatch,
  unlockImportedLabels,
  countLockedLabels,
  type CaptionLabelItem,
  type LabelReplaceReport,
} from './label-backup';

/**
 * 外部视觉模型的照片描述（caption）交接。
 *
 * 数据流（全程照片不出本机、不写远程 API）：
 *   ① 导出：把每个照片源根目录里「待描述」的照片写成 <源根>/_colanas_ai/manifest.jsonl；
 *   ② 主力机：读 manifest.jsonl，用本地 VLM 逐张生成 caption，追加写 captions.jsonl；
 *   ③ 导入：读回每个源根目录的 captions.jsonl，按 content_md5 落到 photo_captions。
 *
 * 为什么以 `content_md5` 为匹配键：路径在整理 / 换盘 / 跨机器之间会变，内容摘要不会。
 * 但**清单里的 md5 一律来自数据库**（照片首次入库时固化的内容指纹），
 * 绝不由外部按当前文件现算 —— 照片补过 GPS / 旋转 / 重编码后字节已变，
 * 现算出来的 md5 和库里对不上，整批会被判「找不到照片」。
 */

/** 交接目录名：放在每个照片源根目录下，扫描器按隐藏目录跳过（`.` 开头）。 */
export const AI_DIR = '.colanas_ai';
export const MANIFEST_FILE = 'manifest.jsonl';
export const CAPTIONS_FILE = 'captions.jsonl';
export const GUIDE_FILE = '导入方案.md';

/** 这些目录段一律跳过（与项目「old/ 子目录不处理」的约定一致） */
const SKIP_SEGMENT = /(^|[\\/])old([\\/]|$)/i;

const MD5_RE = /^[0-9a-f]{32}$/;

/** 源根目录的绝对路径。库根允许是绝对路径（D:/Photos、UNC），也允许相对 files 根。 */
function libraryRootAbs(rootPath: string): string | null {
  const raw = String(rootPath || '').trim();
  if (!raw) return null;
  try {
    return isAbsoluteInput(raw) ? path.resolve(absoluteInput(raw)) : resolveInRoot(filesRoot(), raw);
  } catch {
    return null;
  }
}

function toPosix(p: string): string {
  return p.split(path.sep).join('/');
}

/**
 * 把 photo_items.rel_path 归一化成「相对库根」的 POSIX 路径。
 *
 * 真库里的 rel_path 存在三种形态（见 content-md5.ts 的注释）：
 *  ① 绝对路径（`G:/Photos/x/IMG.jpg`，历史库主流形态）；
 *  ② 相对 files 根；
 *  ③ 相对库根。
 * 主力机是按「自己的挂载根 + rel」拼绝对路径的，所以这里必须统一成相对库根。
 * 已经是相对路径的原样返回；是绝对路径且落在库根内的剥掉前缀；落在根外的
 * 返回空串（调用方跳过——这种照片脚本无法定位，不该塞进清单里制造假路径）。
 */
function relToRoot(rootAbs: string, relPath: string): string {
  const raw = String(relPath || '').trim();
  if (!raw) return '';
  if (!isAbsoluteInput(raw)) return toPosix(raw);
  const abs = path.resolve(absoluteInput(raw));
  const base = path.resolve(rootAbs);
  const rel = path.relative(base, abs);
  if (!rel || rel === '.') return '';
  if (rel.startsWith('..') || path.isAbsolute(rel)) return '';
  return toPosix(rel);
}

export interface ExportReport {
  /** 处理了几个库 */
  libraries: number;
  /** 写出的清单总行数 */
  rows: number;
  /** 因没有 content_md5 被跳过的照片数（这些照片暂时无法被匹配回来） */
  noMd5: number;
  /** 写失败的库（根目录不可写 / 不存在） */
  failed: Array<{ libraryId: string; root: string; reason: string }>;
}

/**
 * 导出所有照片源根目录的待描述清单（manifest.jsonl）+ 任务说明（导入方案.md）。
 *
 * 以「库里所有未回收、未永久移出的照片」为准写全量快照；已生成过 caption 的也照写，
 * 由主力机用自己那边的 captions.jsonl 做去重（manifest 只负责「有哪些照片」，
 * captions 才负责「哪些做过了」）。这样两边职责单一、断点续跑简单。
 */
export async function exportManifests(k: KernelApi): Promise<ExportReport> {
  const report: ExportReport = { libraries: 0, rows: 0, noMd5: 0, failed: [] };
  const libs = (
    await sql<{ id: string; name: string; root_path: string }>`
      select id, name, root_path from photo_libraries where root_path <> ''
    `.execute(k.db)
  ).rows;

  const guide = await readGuide();
  for (const lib of libs) {
    const rootAbs = libraryRootAbs(lib.root_path);
    if (!rootAbs) {
      report.failed.push({ libraryId: lib.id, root: lib.root_path, reason: '库根无法解析' });
      continue;
    }
    const outDir = path.join(rootAbs, AI_DIR);
    try {
      await fsp.mkdir(outDir, { recursive: true });
    } catch (err) {
      report.failed.push({ libraryId: lib.id, root: rootAbs, reason: `建目录失败：${String(err)}` });
      continue;
    }

    const rows = (
      await sql<{
        id: string;
        rel_path: string;
        size: number;
        content_md5: string | null;
        media_kind: string | null;
      }>`
        select id, rel_path, size, content_md5, media_kind
          from photo_items
         where library_id = ${lib.id}
         order by rel_path
      `.execute(k.db)
    ).rows;

    const lines: string[] = [];
    for (const r of rows) {
      // 视频没有可描述的画面帧语义，跳过（Live Photo 的主图仍是图片，保留）
      if (String(r.media_kind || '') === 'video') continue;
      if (SKIP_SEGMENT.test(String(r.rel_path || ''))) continue;
      const md5 = String(r.content_md5 || '').trim().toLowerCase();
      if (!MD5_RE.test(md5)) {
        report.noMd5 += 1;
        continue;
      }
      const rel = relToRoot(rootAbs, String(r.rel_path || ''));
      // 归一化后拿不到相对路径（照片不在该库根内）→ 跳过，别写个空 rel 制造假路径
      if (!rel) continue;
      lines.push(
        JSON.stringify({
          id: r.id,
          md5,
          // 相对库根的路径，主力机按自己挂载的库根拼绝对路径
          rel,
          size: Number(r.size) || 0,
        }),
      );
    }

    try {
      // 原子写：先写 .tmp 再 rename，避免主力机读到半截文件。
      // 内容与上次一致就不重写 —— 扫描可能很频繁，重复写同一份清单只会制造无谓 IO。
      const manifestPath = path.join(outDir, MANIFEST_FILE);
      const body = lines.length ? `${lines.join('\n')}\n` : '';
      let changed = true;
      try {
        const prev = await fsp.readFile(manifestPath, 'utf8');
        changed = prev !== body;
      } catch {
        changed = true;
      }
      if (changed) {
        const tmp = `${manifestPath}.tmp`;
        await fsp.writeFile(tmp, body, 'utf8');
        await fsp.rename(tmp, manifestPath);
      }
      // 说明文档同样按需写（内容固定，变了才覆盖）
      const guidePath = path.join(outDir, GUIDE_FILE);
      let guideChanged = true;
      try {
        guideChanged = (await fsp.readFile(guidePath, 'utf8')) !== guide;
      } catch {
        guideChanged = true;
      }
      if (guideChanged) await fsp.writeFile(guidePath, guide, 'utf8');
      report.libraries += 1;
      report.rows += lines.length;
    } catch (err) {
      report.failed.push({ libraryId: lib.id, root: rootAbs, reason: `写文件失败：${String(err)}` });
    }
  }
  return report;
}

export interface ImportReport {
  /** 扫过几个源根目录 */
  libraries: number;
  /** captions.jsonl 里读到的有效行数 */
  lines: number;
  /** 命中照片并写入的行数 */
  matched: number;
  /** 库里找不到对应 md5 的行数（照片未入库 / md5 变了） */
  unmatched: number;
  /** 格式错误被丢弃的行数 */
  invalid: number;
  /** 找不到 captions.jsonl 的库 */
  missingFile: Array<{ libraryId: string; root: string }>;
  /** 写失败的库 */
  failed: Array<{ libraryId: string; root: string; reason: string }>;
  /** 场景 / 活动标签替换结果（含旧标签备份批次）；没有可替换内容时为 null */
  labels: LabelReplaceReport | null;
}

/**
 * 导入所有源根目录的 captions.jsonl → photo_captions。
 *
 * 按 md5 匹配库内照片；同一 md5 可能对应多张（重复照片），逐张写。
 * 幂等：已存在的描述被覆盖（`on conflict do update`），重复导入不产生脏数据。
 *
 * `owner` 非空时只处理该账号有归属的相册源：描述导入是账号动作，
 * 不能顺手把别人库里的 captions.jsonl 读进来（也不该让来源页显示别人的待导入行数）。
 */
export async function importCaptions(k: KernelApi, owner?: string): Promise<ImportReport> {
  const report: ImportReport = {
    libraries: 0,
    lines: 0,
    matched: 0,
    unmatched: 0,
    invalid: 0,
    missingFile: [],
    failed: [],
    labels: null,
  };
  // 一次导入 = 一个备份批次：所有库的场景 / 活动旧标签都记在同一个 batch 下，
  // 回滚时一次还原整批，不会只还原一半。
  const labelBatchId = newLabelBatchId();
  const labelItems = new Map<string, CaptionLabelItem>();
  const libs = (
    owner
      ? await sql<{ id: string; root_path: string }>`
          select id, root_path from photo_libraries
           where root_path <> ''
             and id in (select id from photo_library_scope where owner_id = ${owner})
        `.execute(k.db)
      : await sql<{ id: string; root_path: string }>`
          select id, root_path from photo_libraries where root_path <> ''
        `.execute(k.db)
  ).rows;

  const ts = Math.floor(Date.now() / 1000);
  for (const lib of libs) {
    const rootAbs = libraryRootAbs(lib.root_path);
    if (!rootAbs) continue;
    const file = path.join(rootAbs, AI_DIR, CAPTIONS_FILE);
    let raw: string;
    try {
      raw = await fsp.readFile(file, 'utf8');
    } catch {
      report.missingFile.push({ libraryId: lib.id, root: rootAbs });
      continue;
    }
    report.libraries += 1;

    // md5 → 该库内的 photo_id 列表（一次查全，避免每行一次查询）；
    // id → photo_id 作为兜底匹配键：主力机若把 md5 抄错 / 大小写不一致 / 照片重编码过，
    // 清单里的 id 仍然能精确对上，不至于整批被算成「找不到照片」。
    const byMd5 = new Map<string, string[]>();
    const byId = new Map<string, string>();
    const photos = (
      await sql<{ id: string; md5: string; media_kind: string; rel_path: string }>`
        select id, lower(content_md5) as md5, media_kind, rel_path
          from photo_items
         where library_id = ${lib.id} and content_md5 is not null and content_md5 <> ''
      `.execute(k.db)
    ).rows;
    for (const p of photos) {
      byId.set(String(p.id), String(p.id));
      const key = String(p.md5 || '').trim().toLowerCase();
      if (!MD5_RE.test(key)) continue;
      const list = byMd5.get(key);
      if (list) list.push(p.id);
      else byMd5.set(key, [p.id]);
    }

    // 收集本库要写的行，最后按批提交：逐行 insert 在 2 万条时要把请求拖到超时，
    // 客户端看到的就是「点了没反应」。
    type PendingRow = {
      id: string;
      caption: string;
      tags: string;
      activity: string;
      textInImage: string;
      model: string;
      promptVer: string;
    };
    const pending: PendingRow[] = [];

    for (const line of raw.split(/\r?\n/)) {
      const text = line.trim();
      if (!text) continue;
      let rec: Record<string, unknown>;
      try {
        rec = JSON.parse(text) as Record<string, unknown>;
      } catch {
        report.invalid += 1;
        continue;
      }
      const md5 = String(rec.md5 ?? '').trim().toLowerCase();
      const caption = String(rec.caption ?? '').trim();
      if (!caption) {
        report.invalid += 1;
        continue;
      }
      report.lines += 1;
      let ids = MD5_RE.test(md5) ? byMd5.get(md5) : undefined;
      if ((!ids || ids.length === 0) && rec.id) {
        const fallback = byId.get(String(rec.id));
        if (fallback) ids = [fallback];
      }
      if (!ids || ids.length === 0) {
        report.unmatched += 1;
        continue;
      }
      const hasTags = Array.isArray(rec.tags);
      const tags = hasTags ? (rec.tags as unknown[]).map((t) => String(t)).filter(Boolean) : [];
      const hasActivity = Object.prototype.hasOwnProperty.call(rec, 'activity');
      const activity = String(rec.activity ?? '').trim();
      const textInImage = String(rec.text ?? rec.text_in_image ?? '').trim();
      const model = String(rec.model ?? '').trim();
      const promptVer = String(rec.promptVer ?? rec.prompt_ver ?? '').trim();
      const tagsJson = JSON.stringify(tags);
      for (const id of ids) {
        pending.push({
          id,
          caption,
          tags: tagsJson,
          activity,
          textInImage,
          model,
          promptVer,
        });
        // 同一张照片若在文件里出现多次，最后一次的标签为准（与描述 upsert 口径一致）
        labelItems.set(id, { photoId: id, tags, hasTags, activity, hasActivity });
      }
    }

    // 每 500 行一个事务：既有批量提交的速度，也不会让一次异常回滚整库。
    const CHUNK = 500;
    for (let i = 0; i < pending.length; i += CHUNK) {
      const chunk = pending.slice(i, i + CHUNK);
      try {
        await k.db.transaction().execute(async (trx: any) => {
          for (const row of chunk) {
            await sql`
              insert into photo_captions
                (photo_id, caption, tags, activity, text_in_image, model, prompt_ver, created_at, updated_at)
              values
                (${row.id}, ${row.caption}, ${row.tags}, ${row.activity}, ${row.textInImage},
                 ${row.model}, ${row.promptVer}, ${ts}, ${ts})
              on conflict(photo_id) do update set
                caption = excluded.caption,
                tags = excluded.tags,
                activity = excluded.activity,
                text_in_image = excluded.text_in_image,
                model = excluded.model,
                prompt_ver = excluded.prompt_ver,
                updated_at = excluded.updated_at
            `.execute(trx);
          }
        });
        report.matched += chunk.length;
      } catch (err) {
        report.failed.push({
          libraryId: lib.id,
          root: rootAbs,
          reason: `第 ${i + 1}~${i + chunk.length} 行写入失败：${String(err)}`,
        });
      }
    }
  }

  // 描述写完后替换场景 / 活动标签：旧标签先整份备份（labelBatchId），
  // 再按 captions 的 tags / activity 重写。失败不影响描述本身已入库的结果，
  // 但要如实写进 failed，界面才能提示「描述进了、标签没替换」。
  if (labelItems.size > 0) {
    try {
      report.labels = await replaceLabelsFromCaptions(
        k,
        owner || '',
        labelBatchId,
        [...labelItems.values()],
      );
    } catch (err) {
      report.failed.push({
        libraryId: '*',
        root: '',
        reason: `标签替换失败（描述已导入）：${String(err)}`,
      });
    }
  }
  return report;
}

/** 任务说明正文：从设计文档读；读不到时给一份最小可用的内嵌版本。 */
async function readGuide(): Promise<string> {
  const candidates = [
    path.join(process.cwd(), 'docs', 'design', '照片描述生成-主力机任务说明.md'),
    path.join(__dirname, '..', '..', '..', '..', 'docs', 'design', '照片描述生成-主力机任务说明.md'),
  ];
  for (const p of candidates) {
    if (/[\\/]\.colanas_ai([\\/]|$)/.test(p)) continue;
    try {
      return await fsp.readFile(p, 'utf8');
    } catch {
      /* 试下一个 */
    }
  }
  return [
    '# 照片描述生成 · 主力机任务',
    '',
    '读同目录 manifest.jsonl，用本地视觉语言模型逐张生成中文描述，追加写 captions.jsonl。',
    '照片不出本机，不改数据库、不改照片文件。',
    '',
    '## 文件位置',
    '本文件所在目录（每个照片源根目录下的 .colanas_ai/）里：',
    '- manifest.jsonl  项目导出的待处理清单，会随扫描自动更新',
    '- captions.jsonl  由你生成并追加写',
    '',
    '## 四条铁律',
    '1. 清单里的 md5 原样带回输出，不要自己重新算文件 MD5（库里存的是首次入库时的指纹，',
    '   照片补过 GPS / 旋转 / 重编码后当前文件的 MD5 已变，自己算的匹配不上）。',
    '2. 跳过 rel 中含 old/ 目录段的照片。',
    '3. captions.jsonl 只追加，不覆写、不排序；中断后靠"跳过已处理的 md5"续跑。',
    '4. 只写 captions.jsonl，不碰数据库、不改照片。',
    '',
    '## 输入 manifest.jsonl（每行一张）',
    '{"id":"...","md5":"32位小写hex","rel":"相对本库根的路径","size":123}',
    '读图绝对路径 = <你挂载的库根> + "/" + rel。',
    '',
    '## 输出 captions.jsonl（每行一张，追加）',
    '{"md5":"...","id":"...","size":123,"caption":"…","tags":["…"],"activity":"","text":"","model":"qwen3-vl-8b-fp8","promptVer":"v1","ts":1764900000}',
    '- md5 与清单逐字符一致；caption 非空、≤80 字；tags 取自库内标签词表。',
    '- model / promptVer 换模型或改指令时改这里，便于只重跑变化的那批。',
    '',
    '## 给模型的指令',
    '你是照片标注助手。只根据图片中可见的内容回答，不推测拍摄时间、地点、人物身份。',
    '输出严格 JSON：{"caption":"1-2句中文描述：主体+动作或状态+场景+可见细节",',
    '"tags":["从词表选5-8个"],"activity":"图中活动或空串","text":"图中可读文字或空串"}',
    '规则：tags 必须来自词表；看不清的不写；不写情绪揣测（除非表情明确）；caption ≤80 字。',
    '',
    '## 模型与参数',
    '本地 Qwen3-VL-8B FP8（约 8.2GB，16GB 显存合适），Ollama / llama.cpp CUDA，',
    'OpenAI 兼容 API；temperature=0.2，max_tokens=256，JSON 模式；图片缩到长边 1024~1536。',
    '',
    '## 完成后',
    '把 captions.jsonl 留在 .colanas_ai/ 里，项目侧执行导入：',
    '  客户端/接口 POST /api/v1/photo/captions/import，或命令行 npm run photo:captions:import',
    '',
  ].join('\n');
}

/** 运行中状态：防止并发导出（扫描后自动踢 + 手动触发同时进来） */
let exporting = false;

/**
 * 导出节流：backfill 每批补完 md5 都会踢一次，不能每 3 秒重写一份 5 万行清单。
 * 10 秒窗口内最多真正导出一次；窗口结束前最后一次踢不会被吞（timer 收尾）。
 */
let lastExportAt = 0;
let exportTimer: ReturnType<typeof setTimeout> | null = null;

async function runExport(k: KernelApi): Promise<void> {
  if (exporting) return;
  exporting = true;
  try {
    const r = await exportManifests(k);
    if (r.rows > 0 || r.failed.length > 0) {
      k.log.info({ ...r }, 'photo.captions manifest exported');
    }
  } catch (err) {
    k.log.warn({ err: String(err) }, 'photo.captions manifest export failed');
  } finally {
    exporting = false;
    lastExportAt = Date.now();
  }
}

/**
 * 把最新清单刷到各源根目录（去抖 + 节流）。
 *
 * 触发点：扫描完成、新建库、改根目录、md5 回补每批。写 5 万行的清单要几秒，
 * 扫描接口不该等它；某个源根不可写只记日志，不能把整次扫描判失败。
 */
export function kickManifestExport(k: KernelApi): void {
  if (exportTimer) return; // 已排程，合并这次
  const wait = Math.max(0, 10_000 - (Date.now() - lastExportAt));
  exportTimer = setTimeout(() => {
    exportTimer = null;
    void runExport(k);
  }, wait);
  exportTimer.unref?.();
}

/** 读取各源根目录下 captions.jsonl 的存在与行数（给来源页决定是否显示「导入」按钮）。 */
export interface CaptionInboxItem {
  libraryId: string;
  name: string;
  root: string;
  /** captions.jsonl 的有效行数；文件不存在为 0 */
  lines: number;
  /** 文件是否存在 */
  exists: boolean;
}

/**
 * `owner` 非空时只统计该账号有归属的相册源。
 *
 * 此前查的是 `photo_libraries` 全表，任何登录用户都会看到别人的库在
 * 「N 个来源有 M 条描述待导入」，点导入还会真的去读别人目录里的文件。
 */
export async function captionInbox(
  k: KernelApi,
  owner?: string,
): Promise<{ items: CaptionInboxItem[]; totalLines: number }> {
  const items: CaptionInboxItem[] = [];
  let totalLines = 0;
  const libs = (
    owner
      ? await sql<{ id: string; name: string; root_path: string }>`
          select id, name, root_path from photo_libraries
           where root_path <> ''
             and id in (select id from photo_library_scope where owner_id = ${owner})
        `.execute(k.db)
      : await sql<{ id: string; name: string; root_path: string }>`
          select id, name, root_path from photo_libraries where root_path <> ''
        `.execute(k.db)
  ).rows;
  for (const lib of libs) {
    const rootAbs = libraryRootAbs(lib.root_path);
    if (!rootAbs) continue;
    const file = path.join(rootAbs, AI_DIR, CAPTIONS_FILE);
    let lines = 0;
    let exists: boolean;
    try {
      const raw = await fsp.readFile(file, 'utf8');
      exists = true;
      for (const line of raw.split(/\r?\n/)) if (line.trim()) lines += 1;
    } catch {
      exists = false;
    }
    if (!exists) continue;
    items.push({ libraryId: lib.id, name: lib.name, root: rootAbs, lines, exists });
    totalLines += lines;
  }
  return { items, totalLines };
}

/**
 * 手动触发路由（hidden，不进 OpenAPI）。
 *
 * - POST /api/v1/photo/captions/export  立即导出清单（扫描后本来也会自动刷，这里给手动补一次）
 * - POST /api/v1/photo/captions/import  读回各源根的 captions.jsonl 导入描述
 * - GET  /api/v1/photo/captions/inbox   各源根 captions.jsonl 存在与行数（来源页判断是否显示导入按钮）
 *
 * 都只做本地文件 + 本地库操作，不碰远程 API；错误信息如实回包，便于面板 / curl 对账。
 */
export async function registerPhotoCaptions(app: FastifyInstance, k: KernelApi): Promise<void> {
  app.post(
    '/api/v1/photo/captions/export',
    secured('photo:write', { schema: { hide: true, tags: ['photo'] } }),
    async () => exportManifests(k),
  );
  app.post(
    '/api/v1/photo/captions/import',
    secured('photo:write', { schema: { hide: true, tags: ['photo'] } }),
    async (req: FastifyRequest) => importCaptions(k, String((req as any).user?.sub || '')),
  );
  app.get(
    '/api/v1/photo/captions/inbox',
    secured('photo:read', { schema: { hide: true, tags: ['photo'] } }),
    async (req: FastifyRequest) => captionInbox(k, String((req as any).user?.sub || '')),
  );

  /**
   * 单张照片的 AI 标注（查看器「属性」面板用）。
   *
   * 为什么不并进 `/photo/exif`：那个接口只读文件头、不碰库；这张卡要读
   * `photo_captions` 与人物簇名字，属于库查询。前端两次请求并发发，
   * 任一失败都不该让另一块消失。
   */
  app.get(
    '/api/v1/photo/ai-info',
    secured('photo:read', { schema: { hide: true, tags: ['photo'] } }),
    async (req: FastifyRequest, reply: FastifyReply) => {
      const q = (req.query || {}) as { id?: string };
      const id = String(q.id || '').trim();
      if (!id) return reply.code(400).send({ error: Err.badRequest, message: 'id required' });
      const uid = String((req as any).user?.sub || '');
      const owned = await sql<{ id: string }>`
        select i.id from photo_items i
          join photo_library_scope s on s.id = i.library_id
         where i.id = ${id} and s.owner_id = ${uid}
         limit 1
      `.execute(k.db);
      if (owned.rows.length === 0) {
        return reply.code(404).send({ error: Err.notFound, message: 'photo not found' });
      }
      const cap = (
        await sql<{
          caption: string;
          tags: string;
          activity: string;
          text_in_image: string;
          model: string;
          prompt_ver: string;
          updated_at: number;
        }>`
          select caption, tags, activity, text_in_image, model, prompt_ver, updated_at
            from photo_captions
           where photo_id = ${id}
           limit 1
        `.execute(k.db)
      ).rows[0];
      if (!cap) return { id, ai: null };
      let tags: string[] = [];
      try {
        const parsed = JSON.parse(String(cap.tags || '[]'));
        if (Array.isArray(parsed)) tags = parsed.map((t) => String(t)).filter(Boolean);
      } catch {
        tags = [];
      }
      // 只列「已命名」的人物簇：未命名的簇名字是空的，写进照片只会得到占位词
      const people = (
        await sql<{ name: string }>`
          select distinct c.name as name
            from photo_faces f
            join photo_face_clusters c on c.id = f.cluster_id
           where f.photo_id = ${id}
             and coalesce(trim(c.name), '') <> ''
           limit 8
        `.execute(k.db)
      ).rows.map((r) => String(r.name));
      return {
        id,
        ai: {
          description: String(cap.caption || ''),
          tags,
          activity: String(cap.activity || ''),
          text: String(cap.text_in_image || ''),
          people,
          model: String(cap.model || ''),
          promptVer: String(cap.prompt_ver || ''),
          updatedAt: Number(cap.updated_at) || null,
        },
      };
    },
  );

  // 标签备份：导入会替换场景 / 活动，这两个接口负责「看备份 + 按批次回滚」。
  const isAdminReq = (req: any) => {
    const scopes = req.user?.scopes;
    return Array.isArray(scopes) && scopes.includes('*');
  };
  app.get(
    '/api/v1/photo/labels/backups',
    secured('photo:read', { schema: { hide: true, tags: ['photo'] } }),
    async (req: FastifyRequest) => {
      const q = (req.query || {}) as { limit?: number };
      const limit = Math.max(1, Math.min(Number(q.limit) || 20, 100));
      const uid = String((req as any).user?.sub || '');
      return {
        items: await listLabelBackups(k, uid, isAdminReq(req), limit),
        locked: await countLockedLabels(k, uid, isAdminReq(req)),
      };
    },
  );
  app.post(
    '/api/v1/photo/labels/restore',
    secured('photo:write', { schema: { hide: true, tags: ['photo'] } }),
    async (req: FastifyRequest, reply: FastifyReply) => {
      const body = (req.body || {}) as { batchId?: string };
      const batchId = String(body.batchId || '').trim();
      if (!batchId) {
        return reply.code(400).send({ error: Err.badRequest, message: 'batchId required' });
      }
      const uid = String((req as any).user?.sub || '');
      const result = await restoreLabelBatch(k, uid, isAdminReq(req), batchId);
      if (!result.ok) {
        return reply
          .code(result.reason === 'forbidden' ? 403 : 404)
          .send({
            error: result.reason === 'forbidden' ? Err.forbidden : Err.notFound,
            message: result.reason === 'forbidden' ? 'forbidden' : 'batch not found',
          });
      }
      return result;
    },
  );
  app.post(
    '/api/v1/photo/labels/unlock',
    secured('photo:write', { schema: { hide: true, tags: ['photo'] } }),
    async (req: FastifyRequest) => {
      const uid = String((req as any).user?.sub || '');
      const count = await unlockImportedLabels(k, uid, isAdminReq(req));
      return { ok: true, count };
    },
  );
}
