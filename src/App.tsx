import { useState, useEffect, useMemo } from 'react';
import { Capacitor } from '@capacitor/core';
import { SovereignNative } from './plugins/sovereignNative';
import { NavState, Note, CalendarEvent, SettingsTab } from './types';
import Sidebar from './components/Sidebar';
import PartitionBar from './components/PartitionBar';
import MainArea from './components/MainArea';
import { getLocalNotes, saveLocalNotes, syncWithBackend, getApiBaseUrl, addSyncLog } from './lib/api';
import { safeStorage } from './utils/safeStorage';
import { emitToast } from './components/UiFeedback';
import { universalExport, universalExportBinary } from './utils/export';
import {
  cleanMarkdownLineForTitle,
  deriveNoteTitle,
  isPlaceholderTitle,
  parseBackupJsonPayload,
  readFileAsTextSafe,
  sanitizeImportedNote,
} from './utils/noteTitle';

function generateUUID(): string {
  return 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, function (c) {
    const r = (Math.random() * 16) | 0;
    const v = c === 'x' ? r : (r & 0x3) | 0x8;
    return v.toString(16);
  });
}

export default function App() {
  const [navState, setNavState] = useState<NavState>('notes');
  const [isSidebarOpen, setIsSidebarOpen] = useState<boolean>(true);
  const [isPartitionOpen, setIsPartitionOpen] = useState<boolean>(true);

  const [notes, setNotes] = useState<Note[]>([]);
  const [activeNoteId, setActiveNoteId] = useState<string | null>(null);
  const [searchQuery, setSearchQuery] = useState<string>('');
  
  // Custom states matching requested requirements
  const [fontSizeLevel, setFontSizeLevel] = useState<number>(() => {
    const saved = safeStorage.getItem('sovereign_font_size');
    return saved ? parseInt(saved, 10) : 2; // default: 2 (Normal)
  });

  const [themeMode, setThemeMode] = useState<'day' | 'night'>(() => {
    return (safeStorage.getItem('sovereign_theme') as 'day' | 'night') || 'night';
  });

  const [deviceProfile, setDeviceProfile] = useState<string>(() => {
    return safeStorage.getItem('sovereign_device_profile') || 'win-pc';
  });

  const [customEvents, setCustomEvents] = useState<CalendarEvent[]>(() => {
    const saved = safeStorage.getItem('sovereign_events');
    return saved ? JSON.parse(saved) : [
      { id: 'event-1', title: '✈️ 飞往东京', date: '2026-05-16', noteId: null },
      { id: 'event-2', title: '🎉 App 发布会', date: '2026-05-10', noteId: null },
    ];
  });

  const [uiScale, setUiScale] = useState<number>(() => {
    const saved = safeStorage.getItem('sovereign_ui_scale');
    return saved ? parseFloat(saved) : 1.0;
  });

  const [webdavConfig, setWebdavConfig] = useState(() => {
    const saved = safeStorage.getItem('sovereign_webdav');
    return saved ? JSON.parse(saved) : {
      url: 'https://dav.jianguoyun.com/dav',
      port: '443',
      path: '/SovereignNotes',
      username: '',
      password: '',
    };
  });

  const [ftpConfig, setFtpConfig] = useState(() => {
    const saved = safeStorage.getItem('sovereign_ftp');
    return saved ? JSON.parse(saved) : {
      host: '192.168.1.100:21',
      user: 'admin',
      pass: '',
      path: '/Backup',
      secure: false
    };
  });

  const [customFestivals, setCustomFestivals] = useState<Record<string, string>>(() => {
    const saved = safeStorage.getItem('sovereign_custom_festivals');
    return saved ? JSON.parse(saved) : {};
  });

  // Independent storage for tags (not stored inside the notes)
  const [independentTags, setIndependentTags] = useState<string[]>(() => {
    const saved = safeStorage.getItem('sovereign_independent_tags');
    return saved ? JSON.parse(saved) : [
      '生活',
      '工作',
      '工作/代码',
      '工作/代码/React',
      '个人/健康',
      '个人/读书'
    ];
  });

  const [noteTagsMap, setNoteTagsMap] = useState<Record<string, string[]>>(() => {
    const saved = safeStorage.getItem('sovereign_note_tags_map');
    return saved ? JSON.parse(saved) : {};
  });

  const [selectedTag, setSelectedTag] = useState<string | null>(null);
  const [selectedFolder, setSelectedFolder] = useState<string | null>(null);
  const [activeSettingsTab, setActiveSettingsTab] = useState<SettingsTab>('general');

  useEffect(() => {
    const handleTouch = () => {
      document.body.classList.add('profile-tablet');
    };
    window.addEventListener('touchstart', handleTouch, { once: true });
    return () => window.removeEventListener('touchstart', handleTouch);
  }, []);

  // Window maximized detection to auto-hide custom titlebar in desktop/tablet mode
  useEffect(() => {
    const checkMaximized = () => {
      const isMax = window.outerWidth >= window.screen.availWidth - 15 && 
                    window.outerHeight >= window.screen.availHeight - 15;
      if (isMax) {
        document.body.classList.add('window-maximized');
      } else {
        document.body.classList.remove('window-maximized');
      }
    };
    window.addEventListener('resize', checkMaximized);
    checkMaximized();
    return () => window.removeEventListener('resize', checkMaximized);
  }, []);

  // Swipe gesture for sidebar (touch/tablet devices)
  useEffect(() => {
    let startX = 0;
    let startY = 0;
    
    const handleTouchStart = (e: TouchEvent) => {
      startX = e.touches[0].clientX;
      startY = e.touches[0].clientY;
    };
    
    const handleTouchEnd = (e: TouchEvent) => {
      const diffX = e.changedTouches[0].clientX - startX;
      const diffY = e.changedTouches[0].clientY - startY;
      
      // Horizontal swipe: trigger if horizontal swipe is substantial & vertical is relatively minor
      if (Math.abs(diffX) > 110 && Math.abs(diffY) < 60) {
        if (diffX > 0) {
          setIsSidebarOpen(true); // Swipe right -> Open Sidebar
        } else {
          setIsSidebarOpen(false); // Swipe left -> Close Sidebar
        }
      }
    };
    
    window.addEventListener('touchstart', handleTouchStart, { passive: true });
    window.addEventListener('touchend', handleTouchEnd, { passive: true });
    
    return () => {
      window.removeEventListener('touchstart', handleTouchStart);
      window.removeEventListener('touchend', handleTouchEnd);
    };
  }, []);

  useEffect(() => {
    document.documentElement.style.setProperty('--global-ui-scale', String(uiScale));
    safeStorage.setItem('sovereign_ui_scale', String(uiScale));
  }, [uiScale]);

  useEffect(() => {
    const handleStateUpdated = () => {
      const savedEvents = safeStorage.getItem('sovereign_events');
      if (savedEvents) setCustomEvents(JSON.parse(savedEvents));

      const savedInd = safeStorage.getItem('sovereign_independent_tags');
      if (savedInd) setIndependentTags(JSON.parse(savedInd));

      const savedMap = safeStorage.getItem('sovereign_note_tags_map');
      if (savedMap) setNoteTagsMap(JSON.parse(savedMap));
    };
    window.addEventListener('sovereign_app_state_updated', handleStateUpdated);
    return () => window.removeEventListener('sovereign_app_state_updated', handleStateUpdated);
  }, []);

  // Check for incoming shared intents from other Android apps
  useEffect(() => {
    let active = true;
    const checkForShareIntent = async () => {
      try {
        if (!Capacitor.isNativePlatform()) return;
        const res = await SovereignNative.getPendingShareIntent();
        if (active && res.hasShare && res.data) {
          const title = res.data.title || '系统分享内容';
          const text = res.data.text || '';
          
          addSyncLog('INFO', `[系统分享] 接收到 Android 系统分享意图: 标题=${title}, 内容长度=${text.length}字`);
          
          // Formulate Markdown content with received title and URL/text
          let formattedContent = `# ${title}\n\n`;
          if (text.startsWith('http://') || text.startsWith('https://')) {
            formattedContent += `🔗 **来源链接**: [${text}](${text})\n\n`;
          } else {
            formattedContent += `${text}\n\n`;
          }
          formattedContent += `*分享自 Android 系统设备 (接收于 ${new Date().toLocaleString()})*\n`;

          handleCreateNote(title, formattedContent, '系统分享');
          emitToast('success', `成功通过系统分享创建笔记「${title}」`);
        }
      } catch (err) {
        console.warn('Failed to fetch pending share intent:', err);
      }
    };

    // Run on startup
    checkForShareIntent();

    // Also run when window gets focus (returns from background share)
    window.addEventListener('focus', checkForShareIntent);
    
    // Periodically poll every 3 seconds to be fast
    const interval = setInterval(checkForShareIntent, 3000);

    return () => {
      active = false;
      window.removeEventListener('focus', checkForShareIntent);
      clearInterval(interval);
    };
  }, [notes]);

  useEffect(() => {
    let cached = getLocalNotes();
    cached = cached.filter(n => n.id !== '__SOVEREIGN_APP_STATE__');
    setNotes(cached);
    if (cached.length > 0) {
      const active = cached.find(n => !n.deleted);
      if (active) setActiveNoteId(active.id);
    }

    // Trigger auto backup (at most 1 per day based on backend Rust logic)
    const runAutoBackup = async () => {
      try {
        await fetch(`${getApiBaseUrl()}/backup/auto/run`, { method: 'POST' });
      } catch (e) {
        console.warn('Auto backup trigger failed:', e);
      }
    };
    runAutoBackup();
  }, []);

  // Sync settings when modified
  useEffect(() => {
    safeStorage.setItem('sovereign_font_size', String(fontSizeLevel));
  }, [fontSizeLevel]);

  useEffect(() => {
    if (themeMode === 'day') {
      document.documentElement.classList.add('theme-light');
      document.documentElement.classList.remove('dark');
      document.body.classList.add('theme-light');
      document.body.classList.remove('dark');
    } else {
      document.documentElement.classList.remove('theme-light');
      document.documentElement.classList.add('dark');
      document.body.classList.remove('theme-light');
      document.body.classList.add('dark');
    }
    safeStorage.setItem('sovereign_theme', themeMode);
  }, [themeMode]);

  useEffect(() => {
    // Remove all old profile classes first
    document.body.classList.remove('profile-win', 'profile-tablet', 'profile-android13', 'profile-android5');
    
    if (deviceProfile === 'win-pc') {
      document.body.classList.add('profile-win');
    } else if (deviceProfile === 'win-tablet') {
      document.body.classList.add('profile-win', 'profile-tablet');
    } else if (deviceProfile === 'android-13') {
      document.body.classList.add('profile-tablet', 'profile-android13');
    } else if (deviceProfile === 'sharp-r2') {
      document.body.classList.add('profile-tablet', 'profile-android5');
    } else if (deviceProfile === 'nokia-n1') {
      document.body.classList.add('profile-tablet', 'profile-android5');
    }
    safeStorage.setItem('sovereign_device_profile', deviceProfile);
  }, [deviceProfile]);

  const applyDevicePreset = (profile: string) => {
    setDeviceProfile(profile);
    if (profile === 'win-pc') {
      setUiScale(1.0);
      setFontSizeLevel(2);
    } else if (profile === 'win-tablet') {
      setUiScale(1.2);
      setFontSizeLevel(3);
    } else if (profile === 'android-13') {
      setUiScale(1.0);
      setFontSizeLevel(2);
    } else if (profile === 'sharp-r2') {
      setUiScale(0.9);
      setFontSizeLevel(1);
    } else if (profile === 'nokia-n1') {
      setUiScale(1.3);
      setFontSizeLevel(4);
    }
  };

  useEffect(() => {
    safeStorage.setItem('sovereign_independent_tags', JSON.stringify(independentTags));
    safeStorage.setItem('sovereign_app_state_updated_at', Date.now().toString());
  }, [independentTags]);

  useEffect(() => {
    safeStorage.setItem('sovereign_note_tags_map', JSON.stringify(noteTagsMap));
    safeStorage.setItem('sovereign_app_state_updated_at', Date.now().toString());
  }, [noteTagsMap]);

  useEffect(() => {
    safeStorage.setItem('sovereign_events', JSON.stringify(customEvents));
    safeStorage.setItem('sovereign_app_state_updated_at', Date.now().toString());
  }, [customEvents]);

  useEffect(() => {
    safeStorage.setItem('sovereign_webdav', JSON.stringify(webdavConfig));
  }, [webdavConfig]);

  useEffect(() => {
    safeStorage.setItem('sovereign_ftp', JSON.stringify(ftpConfig));
  }, [ftpConfig]);

  useEffect(() => {
    safeStorage.setItem('sovereign_custom_festivals', JSON.stringify(customFestivals));
  }, [customFestivals]);

  // 自动且具有防抖功能地将前台笔记同步至 Rust 本地 SQLite 数据库 (实现 LWW 融合)
  useEffect(() => {
    const timer = setTimeout(async () => {
      try {
        const res = await syncWithBackend();
        if (res.success) {
          const purelyNotes = res.notes.filter(n => n.id !== '__SOVEREIGN_APP_STATE__');
          const currentStr = JSON.stringify(notes);
          const syncedStr = JSON.stringify(purelyNotes);
          if (currentStr !== syncedStr) {
            addSyncLog('INFO', `[局域网 LWW 自动同步] 侦测到本地缓存与 SQLite 存在版本差，完成对等差异数据融合 (LWW 策略，合并至 ${purelyNotes.length} 篇)。`);
            setNotes(purelyNotes);
          }
        } else {
          addSyncLog('ERROR', `[局域网 LWW 自动同步] 自动同步最终一致性融合网络异常: ${res.error || '连接服务器失败'}`);
        }
      } catch (e: any) {
        console.warn('Silent local sync to Rust backend failed:', e);
        addSyncLog('ERROR', `[局域网 LWW 自动同步] 自动同步异常报错: ${e?.message || e}`);
      }
    }, 1500); // 防抖 1.5 秒，在用户停止输入后触发
    return () => clearTimeout(timer);
  }, [notes, independentTags, noteTagsMap, customEvents]);

  // 高兼容、低功耗、跨局域网多设备 SSE 实时数据共识监听订阅
  useEffect(() => {
    let sse: EventSource | null = null;
    let reconnectTimeout: any = null;

    function connect() {
      const baseUrl = getApiBaseUrl();
      // sse url: swap /api suffix to /api/events
      const eventsUrl = `${baseUrl.replace(/\/api$/, '')}/api/events`;
      
      console.log('Connecting to real-time sync SSE event stream at:', eventsUrl);
      addSyncLog('INFO', `[局域网 LWW SSE 通讯] 正在初始化建立跨平台局域网广播监听流 (通道地址: ${eventsUrl})...`);
      
      sse = new EventSource(eventsUrl);

      sse.onopen = () => {
        addSyncLog('SUCCESS', `[局域网 LWW SSE 通讯] 成功建立与本地/局域网代理的实时对等网络广播监听服务，状态为【活跃接入】。`);
      };

      sse.onmessage = async (event) => {
        try {
          console.log('SSE Real-time update signal detected:', event.data);
          addSyncLog('INFO', `[局域网 LWW SSE 通讯] 捕获局域网差分消息: ${event.data}。客户端发起 LWW 冲突重组机制。`);
          
          const res = await syncWithBackend();
          if (res.success) {
            const purelyNotes = res.notes.filter(n => n.id !== '__SOVEREIGN_APP_STATE__');
            addSyncLog('SUCCESS', `[局域网 LWW SSE 通讯] 差异重构完毕。前台已合流至全局最新版本记录。`);
            setNotes(purelyNotes);
          } else {
            addSyncLog('ERROR', `[局域网 LWW SSE 通讯] 同步异常断链：${res.error || '未知网络问题'}`);
          }
        } catch (err: any) {
          console.warn('Error reading incoming SSE payload or merging notes:', err);
          addSyncLog('ERROR', `[局域网 LWW SSE 通讯] 广播解析失败: ${err?.message || err}`);
        }
      };

      sse.onerror = () => {
        console.warn('SSE stream disconnected. Attempting auto-reconnection in 5 seconds...', eventsUrl);
        addSyncLog('WARN', `[局域网 LWW SSE 通讯] 侦听流断开或掉路。正在计划于 5 秒后执行微秒级重试（支持局域网断网自我修复）。`);
        if (sse) {
          sse.close();
        }
        reconnectTimeout = setTimeout(connect, 5000);
      };
    }

    connect();

    return () => {
      if (sse) sse.close();
      if (reconnectTimeout) clearTimeout(reconnectTimeout);
    };
  }, []);

  const activeNote = useMemo(() => {
    return notes.find(n => n.id === activeNoteId) || null;
  }, [notes, activeNoteId]);

  function updateNote(id: string, title: string, content: string, extraFields?: Partial<Note>) {
    const now = Date.now();
    const updated = notes.map(n => {
      if (n.id === id) {
        return { ...n, title, content, ...extraFields, updated_at: now };
      }
      return n;
    });
    setNotes(updated);
    saveLocalNotes(updated);
  }

  function updateActiveNote(title: string, content: string, extraFields?: Partial<Note>) {
    if (!activeNoteId) return;
    updateNote(activeNoteId, title, content, extraFields);
  }

  function handleCreateNote(initialTitle?: string, initialContent?: string, folder?: string, extraFields?: Partial<Note>) {
    const now = Date.now();
    const cleanTitle = initialTitle && !isPlaceholderTitle(initialTitle) ? initialTitle.trim() : '';
    const newNote: Note = {
      id: generateUUID(),
      title: cleanTitle,
      content: initialContent ?? '',
      type: 'markdown',
      created_at: now,
      updated_at: now,
      deleted: false,
      folder: folder,
      ...extraFields
    };
    const updated = [newNote, ...notes];
    setNotes(updated);
    saveLocalNotes(updated);
    setActiveNoteId(newNote.id);
    if (!isPartitionOpen) setIsPartitionOpen(true);
  }

  function handleDeleteNote(id: string) {
    const now = Date.now();
    const updated = notes.map(n => {
      if (n.id === id) return { ...n, deleted: true, updated_at: now };
      return n;
    });
    setNotes(updated);
    saveLocalNotes(updated);
    if (activeNoteId === id) {
      const nextActive = updated.find(n => !n.deleted);
      setActiveNoteId(nextActive ? nextActive.id : null);
    }
  }

  // Export full SQLite .db snapshot (primary v4.0.0 backup format)
  async function handleExportDatabase() {
    const dateStr = new Date().toISOString().slice(0, 10);
    const filename = `sovereign_backup_${dateStr}.db`;
    try {
      const response = await fetch(`${getApiBaseUrl()}/backup/export-db`);
      if (response.ok) {
        const buffer = await response.arrayBuffer();
        const bytes = new Uint8Array(buffer);
        if (bytes.byteLength < 100) {
          throw new Error('导出的数据库文件为空');
        }
        await universalExportBinary(bytes, filename, 'application/octet-stream', 'backup');
        return;
      }

      // Fallback for older Rust kernels exposing /backup/manual + /backup/download/:file
      const manualRes = await fetch(`${getApiBaseUrl()}/backup/manual`, { method: 'POST' });
      if (!manualRes.ok) {
        throw new Error(`本地内核服务不可用 (HTTP ${response.status})`);
      }
      const data = await manualRes.json();
      if (!data?.file) {
        throw new Error('未返回有效的备份文件名');
      }
      const dlRes = await fetch(`${getApiBaseUrl()}/backup/download/${encodeURIComponent(data.file)}`);
      if (!dlRes.ok) {
        throw new Error(`下载备份文件失败 (HTTP ${dlRes.status})`);
      }
      const bytes = new Uint8Array(await dlRes.arrayBuffer());
      await universalExportBinary(bytes, data.file, 'application/octet-stream', 'backup');
    } catch (e: any) {
      emitToast('error', `SQLite 数据库导出失败：${e?.message || e}。若当前为纯前端/离线环境，请使用「导出 JSON 快照」。`);
    }
  }

  // Export full JSON snapshot (works offline on every platform without blank files)
  async function handleExportJsonBackup() {
    const dateStr = new Date().toISOString().slice(0, 10);
    const filename = `sovereign_backup_${dateStr}.json`;
    const payload = {
      format: 'sovereignnote-json-backup',
      version: '4.0.0',
      exportedAt: new Date().toISOString(),
      notes,
      customEvents,
      customFestivals,
      independentTags,
      noteTagsMap,
      fontSizeLevel,
    };
    const jsonText = JSON.stringify(payload, null, 2);
    await universalExport(jsonText, filename, 'application/json', 'export');
  }

  function mergeNotesListLww(incoming: Note[], existing: Note[]): Note[] {
    const uniqueMap: Record<string, Note> = {};
    for (const n of existing) {
      uniqueMap[n.id] = n;
    }
    for (const raw of incoming) {
      const n = sanitizeImportedNote(raw);
      if (!n) continue;
      if (!uniqueMap[n.id] || n.updated_at >= uniqueMap[n.id].updated_at) {
        uniqueMap[n.id] = n;
      }
    }
    return Object.values(uniqueMap).sort((a, b) => b.updated_at - a.updated_at);
  }

  // Import full database from JSON text safely
  function handleImportDatabase(jsonData: string) {
    try {
      const parsed = parseBackupJsonPayload(jsonData);
      const finalNotes = mergeNotesListLww(parsed.notes, notes);
      setNotes(finalNotes);
      saveLocalNotes(finalNotes);

      if (parsed.customEvents) {
        setCustomEvents(parsed.customEvents);
      }
      if (parsed.webdavConfig) {
        setWebdavConfig(parsed.webdavConfig);
      }
      if (typeof parsed.fontSizeLevel === 'number') {
        setFontSizeLevel(parsed.fontSizeLevel);
      }
      if (parsed.customFestivals) {
        setCustomFestivals(parsed.customFestivals);
      }
      if (parsed.independentTags) {
        setIndependentTags(Array.from(new Set([...independentTags, ...parsed.independentTags])));
      }
      if (parsed.noteTagsMap) {
        setNoteTagsMap({ ...noteTagsMap, ...parsed.noteTagsMap });
      }
      if (!activeNoteId && finalNotes.length > 0) {
        const firstActive = finalNotes.find((n) => !n.deleted);
        if (firstActive) setActiveNoteId(firstActive.id);
      }
      emitToast('success', `备份恢复成功，已合并 ${parsed.notes.length} 条记录`);
    } catch (e: any) {
      emitToast('error', `备份文件解析失败：${e?.message || e}`);
    }
  }

  // Unified crash-safe backup file importer (.db / .json / .zip)
  async function handleImportBackupFile(file: File) {
    if (!file) return;
    const lowerName = file.name.toLowerCase();

    if (file.size === 0) {
      emitToast('error', '所选备份文件为空（0 字节），无法导入');
      return;
    }

    try {
      if (lowerName.endsWith('.json') || lowerName.endsWith('.txt')) {
        const text = await readFileAsTextSafe(file);
        handleImportDatabase(text);
        return;
      }

      if (lowerName.endsWith('.db') || lowerName.endsWith('.sqlite') || lowerName.endsWith('.zip')) {
        const formData = new FormData();
        formData.append('file', file, file.name);

        const res = await fetch(`${getApiBaseUrl()}/backup/import`, {
          method: 'POST',
          body: formData,
        });

        let payload: any = null;
        try {
          payload = await res.json();
        } catch {
          payload = null;
        }

        if (!res.ok || (payload && payload.success === false)) {
          throw new Error(payload?.error || payload?.message || `服务器返回 HTTP ${res.status}`);
        }

        // Refresh notes immediately via LWW sync
        const synced = await syncWithBackend();
        if (synced.success) {
          const purelyNotes = synced.notes.filter((n) => n.id !== '__SOVEREIGN_APP_STATE__');
          setNotes(purelyNotes);
          saveLocalNotes(purelyNotes);
          const firstActive = purelyNotes.find((n) => !n.deleted);
          if (firstActive) setActiveNoteId(firstActive.id);
        }
        emitToast('success', payload?.message || `已从「${file.name}」安全合并备份数据`);
        return;
      }

      // Unknown extension: try sniffing JSON text safely
      const snippet = await readFileAsTextSafe(file);
      handleImportDatabase(snippet);
    } catch (err: any) {
      emitToast('error', `导入备份失败：${err?.message || err}`);
    }
  }

  // Batch & folder Markdown importer with hierarchical folder tags and duplicate handling
  const handleImportNotesFromFiles = async (
    files: FileList | File[],
    options?: { duplicateMode?: 'update' | 'skip' }
  ) => {
    const duplicateMode = options?.duplicateMode || 'update';
    const fileList = Array.from(files || []);
    if (fileList.length === 0) return;

    const now = Date.now();
    const workingNotes = [...notes];
    const indexByTitle = new Map<string, number>();
    workingNotes.forEach((n, idx) => {
      if (!n.deleted) {
        const key = deriveNoteTitle(n).toLowerCase();
        if (key && !indexByTitle.has(key)) {
          indexByTitle.set(key, idx);
        }
      }
    });

    const nextIndependentTags = new Set<string>(independentTags);
    const nextNoteTagsMap: Record<string, string[]> = { ...noteTagsMap };
    const newlyCreatedIds: string[] = [];

    let addedCount = 0;
    let updatedCount = 0;
    let skippedCount = 0;
    let errorCount = 0;
    const prevTagSize = nextIndependentTags.size;

    for (const file of fileList) {
      const lower = file.name.toLowerCase();
      const isSupported =
        lower.endsWith('.md') ||
        lower.endsWith('.markdown') ||
        lower.endsWith('.txt') ||
        lower.endsWith('.html') ||
        lower.endsWith('.htm') ||
        lower.endsWith('.json');
      if (!isSupported) {
        skippedCount++;
        continue;
      }

      try {
        const text = await readFileAsTextSafe(file);
        const relPath = ((file as any).webkitRelativePath || '').replace(/\\/g, '/').trim();
        let folderTag: string | undefined;
        let folderName: string | undefined;
        if (relPath.includes('/')) {
          const parts = relPath.split('/').filter(Boolean);
          parts.pop(); // remove filename
          if (parts.length > 0) {
            // Limit hierarchy depth to 6 levels matching tag tree
            const cleanParts = parts
              .slice(0, 6)
              .map((p: string) => p.replace(/[#\s]+/g, '_').trim())
              .filter(Boolean);
            if (cleanParts.length > 0) {
              folderTag = cleanParts.join('/');
              folderName = cleanParts[cleanParts.length - 1];
              let acc = '';
              for (const seg of cleanParts) {
                acc = acc ? `${acc}/${seg}` : seg;
                nextIndependentTags.add(acc);
              }
            }
          }
        }

        if (lower.endsWith('.json')) {
          const parsed = parseBackupJsonPayload(text);
          for (const rawNote of parsed.notes) {
            const normalizedTitle = deriveNoteTitle(rawNote);
            const titleKey = normalizedTitle.toLowerCase();
            const existingIdx = indexByTitle.get(titleKey);
            if (existingIdx !== undefined && duplicateMode === 'skip') {
              skippedCount++;
              continue;
            }
            if (existingIdx !== undefined && duplicateMode === 'update') {
              const target = workingNotes[existingIdx];
              workingNotes[existingIdx] = {
                ...target,
                title: isPlaceholderTitle(rawNote.title) ? normalizedTitle : rawNote.title,
                content: rawNote.content,
                folder: folderName || rawNote.folder || target.folder,
                updated_at: now,
              };
              if (folderTag) {
                nextNoteTagsMap[target.id] = Array.from(new Set([...(nextNoteTagsMap[target.id] || []), folderTag]));
              }
              updatedCount++;
            } else {
              const newItem: Note = {
                ...rawNote,
                id: workingNotes.some((x) => x.id === rawNote.id) ? generateUUID() : rawNote.id,
                folder: folderName || rawNote.folder,
                updated_at: now,
                deleted: false,
              };
              workingNotes.push(newItem);
              indexByTitle.set(titleKey, workingNotes.length - 1);
              newlyCreatedIds.push(newItem.id);
              if (folderTag) {
                nextNoteTagsMap[newItem.id] = Array.from(new Set([...(nextNoteTagsMap[newItem.id] || []), folderTag]));
              }
              addedCount++;
            }
          }
          continue;
        }

        let content = text.replace(/^\uFEFF/, '');
        let title = file.name.replace(/\.[^/.]+$/, '').trim();

        if (lower.endsWith('.html') || lower.endsWith('.htm')) {
          const parser = new DOMParser();
          const doc = parser.parseFromString(content, 'text/html');
          content = doc.body?.innerText || doc.body?.textContent || content;
        } else if (lower.endsWith('.md') || lower.endsWith('.markdown')) {
          const lines = content.split(/\r?\n/);
          const h1Line = lines.find((line) => /^#\s+/.test(line.trim()));
          if (h1Line) {
            const candidate = cleanMarkdownLineForTitle(h1Line);
            if (candidate && !isPlaceholderTitle(candidate)) {
              title = candidate.slice(0, 60);
            }
          }
        }

        const effectiveTitle = isPlaceholderTitle(title)
          ? deriveNoteTitle({ title: '', content, type: 'markdown' })
          : title;
        const titleKey = effectiveTitle.toLowerCase();
        const matchIdx = workingNotes.findIndex(
          (n) => !n.deleted && deriveNoteTitle(n).toLowerCase() === titleKey
        );

        if (matchIdx >= 0) {
          if (duplicateMode === 'skip') {
            skippedCount++;
            continue;
          }
          const existing = workingNotes[matchIdx];
          workingNotes[matchIdx] = {
            ...existing,
            title: effectiveTitle,
            content,
            folder: folderName || existing.folder,
            updated_at: now,
          };
          if (folderTag) {
            nextNoteTagsMap[existing.id] = Array.from(
              new Set([...(nextNoteTagsMap[existing.id] || []), folderTag])
            );
          }
          updatedCount++;
        } else {
          const newId = generateUUID();
          workingNotes.push({
            id: newId,
            title: effectiveTitle,
            content,
            type: 'markdown',
            folder: folderName,
            created_at: now,
            updated_at: now,
            deleted: false,
          });
          newlyCreatedIds.push(newId);
          if (folderTag) {
            nextNoteTagsMap[newId] = [folderTag];
          }
          addedCount++;
        }
      } catch (err) {
        console.warn('Failed to import file:', file.name, err);
        errorCount++;
      }
    }

    if (addedCount > 0 || updatedCount > 0) {
      const sorted = [...workingNotes].sort((a, b) => b.updated_at - a.updated_at);
      setNotes(sorted);
      saveLocalNotes(sorted);
      setIndependentTags(Array.from(nextIndependentTags));
      setNoteTagsMap(nextNoteTagsMap);
      if (newlyCreatedIds.length > 0) {
        setActiveNoteId(newlyCreatedIds[newlyCreatedIds.length - 1]);
      }
    }

    const tagsAdded = Math.max(0, nextIndependentTags.size - prevTagSize);
    const summaryParts: string[] = [];
    if (addedCount > 0) summaryParts.push(`新增 ${addedCount} 篇`);
    if (updatedCount > 0) summaryParts.push(`更新 ${updatedCount} 篇`);
    if (skippedCount > 0) summaryParts.push(`跳过 ${skippedCount} 个`);
    if (tagsAdded > 0) summaryParts.push(`生成 ${tagsAdded} 个层级标签`);
    if (errorCount > 0) summaryParts.push(`失败 ${errorCount} 个`);

    if (summaryParts.length === 0) {
      emitToast('info', '未找到可导入的 Markdown / 文本文件');
    } else {
      emitToast(errorCount > 0 && addedCount === 0 && updatedCount === 0 ? 'error' : 'success', `导入完成：${summaryParts.join('，')}`);
    }
  };

  return (
    <div className="h-screen flex sn-canvas sn-text font-sans selection:bg-indigo-500 selection:text-white overflow-hidden">
      <Sidebar 
        navState={navState}
        setNavState={(state) => {
          setNavState(state);
          setIsPartitionOpen(true);
        }}
        isOpen={isSidebarOpen}
        setIsOpen={setIsSidebarOpen}
        searchQuery={searchQuery}
        setSearchQuery={setSearchQuery}
        themeMode={themeMode}
        setThemeMode={setThemeMode}
        deviceProfile={deviceProfile}
        applyDevicePreset={applyDevicePreset}
        uiScale={uiScale}
        setUiScale={setUiScale}
        fontSizeLevel={fontSizeLevel}
        setFontSizeLevel={setFontSizeLevel}
      />
      
      <PartitionBar 
        navState={navState}
        isOpen={isPartitionOpen}
        setIsOpen={setIsPartitionOpen}
        notes={notes}
        activeNoteId={activeNoteId}
        setActiveNoteId={setActiveNoteId}
        searchQuery={searchQuery}
        handleCreateNote={handleCreateNote}
        handleDeleteNote={handleDeleteNote}
        updateNote={updateNote}
        selectedTag={selectedTag}
        setSelectedTag={(tag) => {
          setSelectedTag(tag);
          setNavState('notes'); // switch to notes to show results
        }}
        selectedFolder={selectedFolder}
        setSelectedFolder={setSelectedFolder}
        fontSizeLevel={fontSizeLevel}
        setFontSizeLevel={setFontSizeLevel}
        customEvents={customEvents}
        handleExportDatabase={handleExportDatabase}
        handleImportDatabase={handleImportDatabase}
        handleImportNotesFromFiles={handleImportNotesFromFiles}
        independentTags={independentTags}
        setIndependentTags={setIndependentTags}
        noteTagsMap={noteTagsMap}
        setNoteTagsMap={setNoteTagsMap}
        activeSettingsTab={activeSettingsTab}
        setActiveSettingsTab={setActiveSettingsTab}
      />

      <MainArea 
        navState={navState}
        activeNote={activeNote}
        updateActiveNote={updateActiveNote}
        fontSizeLevel={fontSizeLevel}
        setFontSizeLevel={setFontSizeLevel}
        customEvents={customEvents}
        setCustomEvents={setCustomEvents}
        webdavConfig={webdavConfig}
        setWebdavConfig={setWebdavConfig}
        ftpConfig={ftpConfig}
        setFtpConfig={setFtpConfig}
        uiScale={uiScale}
        setUiScale={setUiScale}
        customFestivals={customFestivals}
        setCustomFestivals={setCustomFestivals}
        notes={notes}
        setNotes={setNotes}
        handleCreateNote={handleCreateNote}
        setActiveNoteId={setActiveNoteId}
        setNavState={setNavState}
        handleExportDatabase={handleExportDatabase}
        handleExportJsonBackup={handleExportJsonBackup}
        handleImportDatabase={handleImportDatabase}
        handleImportBackupFile={handleImportBackupFile}
        isPartitionOpen={isPartitionOpen}
        setIsPartitionOpen={setIsPartitionOpen}
        themeMode={themeMode}
        setThemeMode={setThemeMode}
        deviceProfile={deviceProfile}
        applyDevicePreset={applyDevicePreset}
        independentTags={independentTags}
        setIndependentTags={setIndependentTags}
        noteTagsMap={noteTagsMap}
        setNoteTagsMap={setNoteTagsMap}
        activeSettingsTab={activeSettingsTab}
        setActiveSettingsTab={setActiveSettingsTab}
        searchQuery={searchQuery}
        setSearchQuery={setSearchQuery}
      />
    </div>
  );
}

