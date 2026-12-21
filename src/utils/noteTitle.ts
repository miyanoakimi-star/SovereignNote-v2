import { Note } from '../types';

const DEFAULT_UNTITLED_SET = new Set(['无标题', '无标题笔记', 'untitled', 'untitled note']);

function generateFallbackId(): string {
  return 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, (c) => {
    const r = (Math.random() * 16) | 0;
    const v = c === 'x' ? r : (r & 0x3) | 0x8;
    return v.toString(16);
  });
}

/**
 * Check if a note title is effectively empty or still an auto-generated untitled placeholder.
 */
export function isPlaceholderTitle(title?: string | null): boolean {
  const trimmed = (title || '').trim();
  if (!trimmed) return true;
  return DEFAULT_UNTITLED_SET.has(trimmed.toLowerCase());
}

/**
 * Clean a single Markdown content line so it reads cleanly as a note title.
 */
export function cleanMarkdownLineForTitle(rawLine: string): string {
  return rawLine
    .replace(/^\s*(?:#{1,6}\s+|>\s*|[-*+]\s+\[[ xX]\]\s+|[-*+]\s+|\d+\.\s+)/, '')
    .replace(/`([^`]+)`/g, '$1')
    .replace(/\*\*([^*]+)\*\*/g, '$1')
    .replace(/\*([^*]+)\*/g, '$1')
    .replace(/~~([^~]+)~~/g, '$1')
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .replace(/#([a-zA-Z0-9_\u4e00-\u9fa5/]+)/g, '$1')
    .trim();
}

/**
 * Derive the display title for a note:
 * 1) Explicit non-placeholder title wins.
 * 2) Otherwise extract the first meaningful non-empty line from content.
 * 3) Friendly fallback for empty notes (never exposes raw "无标题笔记").
 */
export function deriveNoteTitle(note: Partial<Pick<Note, 'title' | 'content' | 'type'>> | null | undefined): string {
  if (!note) return '新建笔记';
  if (!isPlaceholderTitle(note.title)) {
    return (note.title || '').trim();
  }

  if (note.type === 'whiteboard') return '未命名白板';
  if (note.type === 'mindmap') return '未命名导图';

  const content = typeof note.content === 'string' ? note.content : '';
  const lines = content.split(/\r?\n/);
  for (const line of lines) {
    const cleaned = cleanMarkdownLineForTitle(line);
    if (cleaned && !isPlaceholderTitle(cleaned)) {
      return cleaned.slice(0, 60);
    }
  }

  return '空白笔记';
}

/**
 * Validate and normalize an untrusted imported note object so malformed backup data never crashes rendering.
 */
export function sanitizeImportedNote(raw: any): Note | null {
  if (!raw || typeof raw !== 'object') return null;

  const id = typeof raw.id === 'string' && raw.id.trim() ? raw.id.trim() : generateFallbackId();
  const content = typeof raw.content === 'string' ? raw.content : raw.content != null ? String(raw.content) : '';
  const rawTitle = typeof raw.title === 'string' ? raw.title.trim() : '';
  const type =
    raw.type === 'whiteboard' || raw.type === 'mindmap' || raw.type === 'markdown'
      ? raw.type
      : 'markdown';

  const now = Date.now();
  const createdAtNum = Number(raw.created_at);
  const updatedAtNum = Number(raw.updated_at);
  const created_at = Number.isFinite(createdAtNum) && createdAtNum > 0 ? createdAtNum : now;
  const updated_at = Number.isFinite(updatedAtNum) && updatedAtNum > 0 ? updatedAtNum : created_at;
  const deleted = Boolean(raw.deleted);
  const folder = typeof raw.folder === 'string' && raw.folder.trim() ? raw.folder.trim() : undefined;

  let mindmapData = undefined;
  if (raw.mindmapData && typeof raw.mindmapData === 'object' && Array.isArray(raw.mindmapData.nodes)) {
    mindmapData = { nodes: raw.mindmapData.nodes };
  }

  const normalized: Note = {
    id,
    title: isPlaceholderTitle(rawTitle) ? '' : rawTitle,
    content,
    type,
    created_at,
    updated_at,
    deleted,
    ...(folder ? { folder } : {}),
    ...(mindmapData ? { mindmapData } : {}),
  };

  return normalized;
}

/**
 * Safely parse a JSON backup payload (supports { notes: [...] }, Note[], or single Note).
 */
export function parseBackupJsonPayload(rawText: string): {
  notes: Note[];
  customEvents?: any[];
  webdavConfig?: any;
  fontSizeLevel?: number;
  customFestivals?: Record<string, string>;
  independentTags?: string[];
  noteTagsMap?: Record<string, string[]>;
} {
  const cleaned = rawText.replace(/^\uFEFF/, '').trim();
  if (!cleaned) {
    throw new Error('备份文件内容为空');
  }

  const parsed = JSON.parse(cleaned);
  let rawNotes: any[] | null = null;
  let meta: any = {};

  if (Array.isArray(parsed)) {
    rawNotes = parsed;
  } else if (parsed && typeof parsed === 'object') {
    meta = parsed;
    if (Array.isArray(parsed.notes)) {
      rawNotes = parsed.notes;
    } else if (parsed.id && (parsed.content !== undefined || parsed.title !== undefined)) {
      rawNotes = [parsed];
    }
  }

  if (!rawNotes) {
    throw new Error('未识别到有效的 notes 数据列表，请确认文件格式');
  }

  const notes: Note[] = [];
  for (const item of rawNotes) {
    const clean = sanitizeImportedNote(item);
    if (clean) notes.push(clean);
  }

  return {
    notes,
    customEvents: Array.isArray(meta.customEvents) ? meta.customEvents : undefined,
    webdavConfig: meta.webdavConfig && typeof meta.webdavConfig === 'object' ? meta.webdavConfig : undefined,
    fontSizeLevel: typeof meta.fontSizeLevel === 'number' ? meta.fontSizeLevel : undefined,
    customFestivals:
      meta.customFestivals && typeof meta.customFestivals === 'object' ? meta.customFestivals : undefined,
    independentTags: Array.isArray(meta.independentTags) ? meta.independentTags : undefined,
    noteTagsMap: meta.noteTagsMap && typeof meta.noteTagsMap === 'object' ? meta.noteTagsMap : undefined,
  };
}

/**
 * Legacy-compatible File text reader (works on Android 5.1.1 / Nokia N1 WebView where file.text() may be missing).
 */
export function readFileAsTextSafe(file: File): Promise<string> {
  if (typeof file.text === 'function') {
    return file.text().catch(() => readWithFileReaderText(file));
  }
  return readWithFileReaderText(file);
}

function readWithFileReaderText(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(typeof reader.result === 'string' ? reader.result : '');
    reader.onerror = () => reject(new Error(`读取文件失败：${file.name}`));
    reader.onabort = () => reject(new Error(`已中止读取文件：${file.name}`));
    reader.readAsText(file, 'utf-8');
  });
}

/**
 * Legacy-compatible binary File -> Base64 reader for safe native bridge / backup uploads.
 */
export function readFileAsBase64Safe(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const result = typeof reader.result === 'string' ? reader.result : '';
      const commaIdx = result.indexOf(',');
      resolve(commaIdx >= 0 ? result.slice(commaIdx + 1) : result);
    };
    reader.onerror = () => reject(new Error(`读取二进制文件失败：${file.name}`));
    reader.readAsDataURL(file);
  });
}

/**
 * Convert UTF-8 string to Base64 safely without call-stack overflow on large backups.
 */
export function utf8ToBase64(str: string): string {
  const bytes = new TextEncoder().encode(str);
  let binary = '';
  const chunkSize = 0x8000;
  for (let i = 0; i < bytes.length; i += chunkSize) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunkSize));
  }
  return btoa(binary);
}
