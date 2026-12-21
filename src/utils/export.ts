import { Capacitor } from '@capacitor/core';
import { emitToast } from '../components/UiFeedback';
import { SovereignNative } from '../plugins/sovereignNative';

function getFileExtension(filename: string): string {
  const dot = filename.lastIndexOf('.');
  if (dot < 0) return '.txt';
  return filename.slice(dot).toLowerCase();
}

function normalizeMimeType(mimeType: string, filename: string): string {
  const ext = getFileExtension(filename);
  if (ext === '.json') return 'application/json;charset=utf-8';
  if (ext === '.md' || ext === '.markdown') return 'text/markdown;charset=utf-8';
  if (ext === '.txt') return 'text/plain;charset=utf-8';
  if (ext === '.db' || ext === '.sqlite') return 'application/octet-stream';
  if (ext === '.zip') return 'application/zip';
  if (mimeType && !mimeType.includes('charset') && (mimeType.startsWith('text/') || mimeType === 'application/json')) {
    return `${mimeType};charset=utf-8`;
  }
  return mimeType || 'application/octet-stream';
}

function triggerAnchorDownload(blob: Blob, filename: string): boolean {
  try {
    const url = URL.createObjectURL(blob);
    const link = document.createElement('a');
    link.href = url;
    link.download = filename;
    link.rel = 'noopener';
    link.style.display = 'none';
    document.body.appendChild(link);
    link.click();
    // Keep object URL alive long enough for desktop & legacy WebView download managers to finish reading
    setTimeout(() => {
      if (link.parentNode) {
        link.parentNode.removeChild(link);
      }
      URL.revokeObjectURL(url);
    }, 60000);
    return true;
  } catch (err) {
    console.error('Anchor download failed:', err);
    return false;
  }
}

function uint8ToBase64(bytes: Uint8Array): string {
  let binary = '';
  const chunkSize = 0x8000;
  for (let i = 0; i < bytes.length; i += chunkSize) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunkSize));
  }
  return btoa(binary);
}

/**
 * Export binary content (such as SQLite .db or .zip backups) reliably across Desktop, Web, and Android.
 */
export const universalExportBinary = async (
  bytes: Uint8Array,
  filename: string,
  mimeType: string = 'application/octet-stream',
  folderName: string = 'backup'
): Promise<boolean> => {
  if (!bytes || bytes.byteLength === 0) {
    emitToast('error', `导出失败：「${filename}」内容为空`);
    return false;
  }

  const normalizedMime = normalizeMimeType(mimeType, filename);

  // Android native direct write avoids WebView 0-byte blob downloads
  if (Capacitor.isNativePlatform()) {
    try {
      const res = await SovereignNative.exportFile({
        folderName,
        filename,
        content: uint8ToBase64(bytes),
        encoding: 'base64',
      });
      if (res.success) {
        emitToast('success', `导出成功：${res.path || `SovereignNote/${folderName}/${filename}`}`);
        return true;
      }
      throw new Error(res.message || '写入文件失败');
    } catch (err: any) {
      emitToast('error', `移动端导出失败：${err?.message || err}`);
      return false;
    }
  }

  const blob = new Blob([bytes as unknown as BlobPart], { type: normalizedMime });
  const ext = getFileExtension(filename);

  if ('showSaveFilePicker' in window) {
    try {
      const baseMime = normalizedMime.split(';')[0];
      const handle = await (window as any).showSaveFilePicker({
        suggestedName: filename,
        types: [{ description: 'SovereignNote File', accept: { [baseMime]: [ext] } }],
      });
      const writable = await handle.createWritable();
      await writable.write(blob);
      await writable.close();
      emitToast('success', `导出成功：${filename}（${Math.max(1, Math.round(bytes.byteLength / 1024))} KB）`);
      return true;
    } catch (err: any) {
      if (err?.name === 'AbortError') return false;
      // Fall through to standard anchor download
    }
  }

  const ok = triggerAnchorDownload(blob, filename);
  if (ok) {
    emitToast('success', `已触发下载：${filename}`);
  } else {
    emitToast('error', `导出失败：无法保存 ${filename}`);
  }
  return ok;
};

/**
 * Export UTF-8 text content (.json, .md, .txt, .mm) reliably across Desktop, Web, and Android without blank files.
 */
export const universalExport = async (
  data: string,
  filename: string,
  mimeType: string = 'application/json',
  folderName: string = 'export'
): Promise<boolean> => {
  const safeContent = typeof data === 'string' ? data : String(data ?? '');
  if (!safeContent || safeContent.length === 0) {
    emitToast('error', `导出失败：「${filename}」内容为空`);
    return false;
  }

  const normalizedMime = normalizeMimeType(mimeType, filename);
  const ext = getFileExtension(filename);
  const isMobile = /Android|webOS|iPhone|iPad|iPod|BlackBerry|IEMobile|Opera Mini/i.test(navigator.userAgent);

  // 1) Capacitor Android native storage write (fixes 0-byte WebView downloads completely)
  if (Capacitor.isNativePlatform()) {
    try {
      const res = await SovereignNative.exportFile({
        folderName,
        filename,
        content: safeContent,
      });
      if (res.success) {
        emitToast('success', `已保存至：${res.path || `SovereignNote/${folderName}/${filename}`}`);
        return true;
      }
    } catch (err: any) {
      console.warn('Native exportFile failed, falling back to mobile export hub:', err);
      emitToast('info', `直写本地存储失败，已切换备用导出方式：${err?.message || err}`);
    }
    showMobileExportHub(safeContent, filename, normalizedMime);
    return true;
  }

  // 2) Desktop modern File System Access API
  if (!isMobile && 'showSaveFilePicker' in window) {
    try {
      const baseMime = normalizedMime.split(';')[0];
      const handle = await (window as any).showSaveFilePicker({
        suggestedName: filename,
        types: [{ description: 'SovereignNote File', accept: { [baseMime]: [ext] } }],
      });
      const writable = await handle.createWritable();
      const encoded = new TextEncoder().encode(safeContent);
      await writable.write(encoded);
      await writable.close();
      emitToast('success', `导出成功：${filename}（${Math.max(1, Math.round(encoded.byteLength / 1024))} KB）`);
      return true;
    } catch (err: any) {
      if (err?.name === 'AbortError') return false;
      // Fall through cleanly to anchor download
      console.warn('showSaveFilePicker failed, falling back to blob download:', err);
    }
  }

  // 3) Standard UTF-8 encoded Blob download (desktop fallback & non-native mobile browsers)
  const blob = new Blob([new TextEncoder().encode(safeContent)], { type: normalizedMime });
  if (!isMobile) {
    const ok = triggerAnchorDownload(blob, filename);
    if (ok) {
      emitToast('success', `导出成功：${filename}`);
      return true;
    }
  }

  // 4) Mobile browser helper modal (share / copy / download)
  showMobileExportHub(safeContent, filename, normalizedMime);
  return true;
};

function showMobileExportHub(data: string, filename: string, mimeType: string) {
  const existingModal = document.getElementById('sovereign-export-modal');
  if (existingModal && existingModal.parentNode) {
    existingModal.parentNode.removeChild(existingModal);
  }

  const modal = document.createElement('div');
  modal.id = 'sovereign-export-modal';
  modal.className = 'fixed inset-0 bg-slate-950/80 flex items-center justify-center p-4 z-[9999]';

  const card = document.createElement('div');
  card.className = 'sn-panel border sn-border rounded-2xl max-w-sm w-full p-6 sn-text shadow-2xl space-y-4 font-sans';

  const titleRow = document.createElement('div');
  titleRow.className = 'flex items-start gap-3 border-b sn-border pb-3.5';

  const iconBadge = document.createElement('div');
  iconBadge.className = 'w-10 h-10 rounded-xl bg-indigo-600/20 text-indigo-500 flex items-center justify-center text-xs font-bold shrink-0';
  iconBadge.textContent = '导出';

  const titleMeta = document.createElement('div');
  titleMeta.className = 'min-w-0 flex-1';

  const titleEl = document.createElement('h3');
  titleEl.className = 'text-sm font-bold sn-text leading-snug';
  titleEl.textContent = '文件导出助手';

  const fileEl = document.createElement('p');
  fileEl.className = 'text-[11px] sn-muted truncate mt-0.5 font-mono';
  fileEl.title = filename;
  fileEl.textContent = `${filename} (${Math.max(1, Math.round(data.length / 1024))} KB)`;

  titleMeta.appendChild(titleEl);
  titleMeta.appendChild(fileEl);
  titleRow.appendChild(iconBadge);
  titleRow.appendChild(titleMeta);
  card.appendChild(titleRow);

  const notice = document.createElement('div');
  notice.className = 'text-xs sn-text-secondary leading-relaxed sn-surface p-3 rounded-xl border sn-border space-y-1';
  const noticeTitle = document.createElement('p');
  noticeTitle.className = 'font-semibold text-indigo-500';
  noticeTitle.textContent = '设备兼容提示';
  const noticeBody = document.createElement('p');
  noticeBody.className = 'sn-muted text-[11px]';
  noticeBody.textContent = '若当前浏览器限制直接写入本地文件，可通过系统分享、复制或标准下载完整保存数据：';
  notice.appendChild(noticeTitle);
  notice.appendChild(noticeBody);
  card.appendChild(notice);

  const buttonStack = document.createElement('div');
  buttonStack.className = 'space-y-2.5';

  const nav = navigator as any;
  const canShare = Boolean(nav.share);

  const shareBtn = document.createElement('button');
  shareBtn.type = 'button';
  shareBtn.className = `w-full h-11 rounded-xl text-xs font-bold flex items-center justify-center transition ${
    canShare
      ? 'bg-indigo-600 hover:bg-indigo-500 text-white'
      : 'sn-surface sn-muted border sn-border cursor-not-allowed'
  }`;
  shareBtn.textContent = '系统分享保存';

  const textContainer = document.createElement('div');
  textContainer.className = 'space-y-1.5 hidden sn-surface p-2.5 rounded-xl border sn-border';

  const textLabel = document.createElement('label');
  textLabel.className = 'text-[11px] text-amber-500 font-semibold block';
  textLabel.textContent = '请全选下方内容手动复制保存：';

  const manualArea = document.createElement('textarea');
  manualArea.className = 'w-full h-24 sn-input border sn-border rounded-lg p-2 text-[11px] sn-text font-mono focus:outline-none focus:border-indigo-500';
  manualArea.readOnly = true;
  manualArea.value = data;

  textContainer.appendChild(textLabel);
  textContainer.appendChild(manualArea);

  const copyBtn = document.createElement('button');
  copyBtn.type = 'button';
  copyBtn.className = 'w-full h-11 sn-elevated hover:border-indigo-500 sn-text border sn-border-strong rounded-xl text-xs font-semibold flex items-center justify-center transition';
  copyBtn.textContent = '复制完整内容到剪贴板';

  const triggerCopy = async () => {
    try {
      if (nav.clipboard && nav.clipboard.writeText) {
        await nav.clipboard.writeText(data);
      } else {
        const textArea = document.createElement('textarea');
        textArea.value = data;
        textArea.style.position = 'fixed';
        textArea.style.opacity = '0';
        document.body.appendChild(textArea);
        textArea.focus();
        textArea.select();
        document.execCommand('copy');
        document.body.removeChild(textArea);
      }
      copyBtn.textContent = '已复制到剪贴板';
      emitToast('success', '内容已复制到剪贴板');
      setTimeout(() => {
        if (modal.parentNode) modal.parentNode.removeChild(modal);
      }, 500);
    } catch {
      textContainer.classList.remove('hidden');
      copyBtn.classList.add('hidden');
    }
  };

  if (canShare) {
    shareBtn.onclick = async () => {
      try {
        shareBtn.textContent = '正在呼起系统分享...';
        const fileBlob = new Blob([new TextEncoder().encode(data)], { type: mimeType });
        const canFileShare = typeof File !== 'undefined' && nav.canShare;
        if (canFileShare) {
          try {
            const file = new File([fileBlob], filename, { type: mimeType.split(';')[0] });
            if (nav.canShare({ files: [file] })) {
              await nav.share({ files: [file], title: filename });
              if (modal.parentNode) modal.parentNode.removeChild(modal);
              return;
            }
          } catch (fileErr: any) {
            if (fileErr?.name === 'AbortError') {
              shareBtn.textContent = '系统分享保存';
              return;
            }
          }
        }
        await nav.share({ text: data, title: filename });
        if (modal.parentNode) modal.parentNode.removeChild(modal);
      } catch (err: any) {
        if (err?.name === 'AbortError') {
          shareBtn.textContent = '系统分享保存';
          return;
        }
        emitToast('info', '系统分享不可用，已切换剪贴板复制');
        triggerCopy();
      }
    };
  } else {
    shareBtn.onclick = () => {
      emitToast('info', '当前环境不支持系统分享，请使用复制或文件下载');
    };
  }

  copyBtn.onclick = triggerCopy;

  const downloadBtn = document.createElement('button');
  downloadBtn.type = 'button';
  downloadBtn.className = 'w-full h-11 sn-surface hover:border-indigo-500 sn-text-secondary rounded-xl text-xs font-semibold flex items-center justify-center transition border sn-border';
  downloadBtn.textContent = '下载文件';
  downloadBtn.onclick = () => {
    const blob = new Blob([new TextEncoder().encode(data)], { type: mimeType });
    const ok = triggerAnchorDownload(blob, filename);
    downloadBtn.textContent = ok ? '已开始下载' : '下载失败，请改用复制';
  };

  buttonStack.appendChild(shareBtn);
  buttonStack.appendChild(copyBtn);
  buttonStack.appendChild(downloadBtn);
  card.appendChild(buttonStack);
  card.appendChild(textContainer);

  const closeBtn = document.createElement('button');
  closeBtn.type = 'button';
  closeBtn.className = 'w-full h-10 bg-transparent sn-muted hover:sn-text rounded-xl text-xs font-semibold transition mt-1';
  closeBtn.textContent = '关闭';
  closeBtn.onclick = () => {
    if (modal.parentNode) modal.parentNode.removeChild(modal);
  };
  card.appendChild(closeBtn);

  modal.appendChild(card);
  document.body.appendChild(modal);
}
