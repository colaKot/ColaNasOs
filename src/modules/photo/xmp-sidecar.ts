import crypto from 'node:crypto';
import fsp from 'node:fs/promises';
import path from 'node:path';
import { sql } from 'kysely';
import type { KernelApi } from '../../../kernel/types';
import { photoItemAbs } from './content-md5';

/**
 * 把 AI 描述写成照片旁边的 XMP 旁车（`<原文件名>.xmp`）。
 *
 * 为什么旁车而不是内嵌 JPEG：
 *  - `content_md5` 是手机备份判重、重复照片合并、描述交接清单的唯一键，
 *    口径是「首次入库时的原始字节指纹、一经写入永不重算」（见 content-md5.ts）。
 *    内嵌 XMP 必然改写照片字节，真实 MD5 就和新指纹对不上；
 *    一旦将来触发回填或被重新扫描，判重链路就会把同一张照片当成新照片。
 *  - 旁车只新增一个 `.xmp` 文件：照片 ID（库 id + rel_path 的 base64）不变、
 *    照片字节不变、扫描器也不会把它收成条目（`isMediaFile` 的白名单里没有 xmp）。
 *
 * 字段口径（与 docs/design/照片描述重导与元数据落盘-计划书.md 一致）：
 *   dc:description  描述        dc:subject   标签
 *   Iptc4xmpCore:Scene / colanas:activity  活动
 *   colanas:text    图中文字    colanas:people  已命名人物（可选）
 *   colanas:metaHash 内容指纹（幂等：一致就跳过）
 */

const XMP_NS_COLANAS = 'https://colanas.local/ns/1.0/';

export interface SidecarReport {
  libraries: number;
  /** 命中描述的照片数（含被跳过/失败的） */
  photos: number;
  written: number;
  unchanged: number;
  /** 非图片、文件缺失等，不当作失败 */
  skipped: number;
  /** 写失败（权限 / 磁盘 / NAS 断连），逐条带原因 */
  failed: Array<{ photoId: string; path: string; reason: string }>;
  dryRun: boolean;
  /** dryRun 时给出前几条将要写入的路径，便于人眼确认落点 */
  preview: Array<{ path: string; hash: string; tags: number; descriptionLen: number }>;
}

type Row = {
  id: string;
  library_id: string;
  root_path: string;
  rel_path: string;
  mime: string | null;
  media_kind: string | null;
  caption: string;
  tags: string;
  activity: string;
  text_in_image: string;
  model: string;
  prompt_ver: string;
};

function esc(value: string): string {
  return String(value ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&apos;');
}

function parseTags(raw: string): string[] {
  try {
    const v = JSON.parse(String(raw || '[]'));
    return Array.isArray(v) ? v.map((t) => String(t).trim()).filter(Boolean).slice(0, 24) : [];
  } catch {
    return [];
  }
}

function metaHash(parts: {
  description: string;
  tags: string[];
  activity: string;
  text: string;
  people: string[];
}): string {
  const h = crypto.createHash('sha1');
  h.update(parts.description);
  h.update('\u0000');
  h.update(parts.tags.join('\u0001'));
  h.update('\u0000');
  h.update(parts.activity);
  h.update('\u0000');
  h.update(parts.text);
  h.update('\u0000');
  h.update(parts.people.join('\u0001'));
  return h.digest('hex');
}

export function buildXmpPacket(input: {
  description: string;
  tags: string[];
  activity: string;
  text: string;
  people: string[];
  model: string;
  promptVer: string;
  hash: string;
}): string {
  const lines: string[] = [];
  lines.push('<?xpacket begin="\uFEFF" id="W5M0MpCehiHzreSzNTczkc9d"?>');
  lines.push('<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="ColaNasOs">');
  lines.push(' <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">');
  lines.push(
    '  <rdf:Description rdf:about=""' +
      ' xmlns:dc="http://purl.org/dc/elements/1.1/"' +
      ' xmlns:Iptc4xmpCore="http://iptc.org/std/Iptc4xmpCore/1.0/xmlns/"' +
      ` xmlns:colanas="${XMP_NS_COLANAS}"` +
      ` colanas:model="${esc(input.model)}"` +
      ` colanas:promptVer="${esc(input.promptVer)}"` +
      ` colanas:metaHash="${esc(input.hash)}"` +
      ` colanas:activity="${esc(input.activity)}"` +
      ` colanas:text="${esc(input.text)}"` +
      (input.people.length
        ? ` colanas:people="${esc(input.people.join(', '))}"`
        : '') +
      '>',
  );
  lines.push('   <dc:description>');
  lines.push('    <rdf:Alt>');
  lines.push(`     <rdf:li xml:lang="x-default">${esc(input.description)}</rdf:li>`);
  lines.push('    </rdf:Alt>');
  lines.push('   </dc:description>');
  if (input.tags.length) {
    lines.push('   <dc:subject>');
    lines.push('    <rdf:Bag>');
    for (const t of input.tags) lines.push(`     <rdf:li>${esc(t)}</rdf:li>`);
    lines.push('    </rdf:Bag>');
    lines.push('   </dc:subject>');
  }
  if (input.activity) {
    lines.push(`   <Iptc4xmpCore:Scene>${esc(input.activity)}</Iptc4xmpCore:Scene>`);
  }
  lines.push('  </rdf:Description>');
  lines.push(' </rdf:RDF>');
  lines.push('</x:xmpmeta>');
  lines.push('<?xpacket end="w"?>');
  lines.push('');
  return lines.join('\n');
}

/** 已存在且是我们写的、内容也算一致时，直接复用（不重写文件，省 NAS 写入） */
async function sidecarUpToDate(file: string, hash: string): Promise<boolean> {
  try {
    const text = await fsp.readFile(file, 'utf8');
    const m = /colanas:metaHash="([0-9a-f]{40})"/.exec(text);
    return !!m && m[1] === hash;
  } catch {
    return false;
  }
}

async function writeAtomic(file: string, body: string): Promise<void> {
  const tmp = `${file}.tmp-${process.pid}-${Math.random().toString(16).slice(2, 8)}`;
  await fsp.writeFile(tmp, body, 'utf8');
  try {
    await fsp.rename(tmp, file);
  } catch (err) {
    // Windows 上目标已存在时 rename 可能 EPERM：删掉再重命名
    const code = (err as NodeJS.ErrnoException).code || '';
    if (code === 'EPERM' || code === 'EEXIST' || code === 'EACCES') {
      await fsp.rm(file, { force: true });
      await fsp.rename(tmp, file);
      return;
    }
    await fsp.rm(tmp, { force: true }).catch(() => undefined);
    throw err;
  }
}

/**
 * 批量写旁车。`libraryId` 为空表示全部库；`limit` 用于试跑；`dryRun` 只统计不落盘。
 */
export async function writeSidecars(
  k: KernelApi,
  opts: {
    libraryId?: string;
    limit?: number;
    dryRun?: boolean;
    force?: boolean;
    concurrency?: number;
  } = {},
): Promise<SidecarReport> {
  const report: SidecarReport = {
    libraries: 0,
    photos: 0,
    written: 0,
    unchanged: 0,
    skipped: 0,
    failed: [],
    dryRun: !!opts.dryRun,
    preview: [],
  };
  const libs = (
    await sql<{ id: string; root_path: string }>`
      select id, root_path from photo_libraries
       where root_path <> ''
         ${
           opts.libraryId
             ? sql`and (id = ${opts.libraryId} or name = ${opts.libraryId}
                        or lower(root_path) like ${'%' + String(opts.libraryId).toLowerCase() + '%'})`
             : sql``
         }
    `.execute(k.db)
  ).rows;
  report.libraries = libs.length;

  const limit = Math.max(0, Number(opts.limit) || 0);
  const rows: Row[] = [];
  for (const lib of libs) {
    const res = await sql<Row>`
      select i.id, i.library_id, ${lib.root_path} as root_path, i.rel_path, i.mime, i.media_kind,
             c.caption, c.tags, c.activity, c.text_in_image, c.model, c.prompt_ver,
             (select group_concat(distinct fc.name) from photo_faces f
                join photo_face_clusters fc on fc.id = f.cluster_id
               where f.photo_id = i.id and coalesce(trim(fc.name), '') <> '') as people
        from photo_items i
        join photo_captions c on c.photo_id = i.id
       where i.library_id = ${lib.id}
         and coalesce(c.caption, '') <> ''
       order by i.rel_path
       ${limit ? sql`limit ${limit}` : sql``}
    `.execute(k.db);
    rows.push(...(res.rows as Row[]));
  }
  report.photos = rows.length;

  const queue = rows.slice();
  const workers = Math.max(1, Math.min(Number(opts.concurrency) || 4, 8));
  let done = 0;

  const worker = async () => {
    for (;;) {
      const row = queue.shift();
      if (!row) return;
      done += 1;
      const abs = photoItemAbs(row.root_path, row.rel_path);
      const isImage = /^image\//i.test(String(row.mime || '')) || row.media_kind === 'image';
      if (!isImage) {
        report.skipped += 1;
        continue;
      }
      const description = String(row.caption || '').trim();
      const tags = parseTags(row.tags);
      const activity = String(row.activity || '').trim();
      const text = String(row.text_in_image || '').trim();
      const people = String((row as unknown as { people?: string }).people || '')
        .split(',')
        .map((s) => s.trim())
        .filter(Boolean)
        .slice(0, 8);
      const hash = metaHash({ description, tags, activity, text, people });
      const sidecar = `${abs}.xmp`;
      try {
        if (!opts.force && (await sidecarUpToDate(sidecar, hash))) {
          report.unchanged += 1;
          continue;
        }
        if (opts.dryRun) {
          if (report.preview.length < 10) {
            report.preview.push({
              path: sidecar,
              hash,
              tags: tags.length,
              descriptionLen: description.length,
            });
          }
          report.written += 1;
          continue;
        }
        // 源文件必须仍在：NAS 断连时 writeFile 会在别的盘上凭空建目录，先把这层挡掉
        await fsp.access(abs);
        const packet = buildXmpPacket({
          description,
          tags,
          activity,
          text,
          people,
          model: String(row.model || ''),
          promptVer: String(row.prompt_ver || ''),
          hash,
        });
        await writeAtomic(sidecar, packet);
        report.written += 1;
      } catch (err) {
        report.skipped += 0;
        if (report.failed.length < 50) {
          report.failed.push({ photoId: row.id, path: sidecar, reason: String(err) });
        }
      }
      if (done % 500 === 0) {
        k.log.info(
          { done, written: report.written, unchanged: report.unchanged, failed: report.failed.length },
          'photo.meta sidecar progress',
        );
      }
    }
  };
  await Promise.all(Array.from({ length: workers }, () => worker()));
  k.log.info({ ...report, failed: report.failed.length }, 'photo.meta sidecar done');
  return report;
}
