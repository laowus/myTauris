<script setup>
import { ref, computed, onMounted, onUnmounted, watch } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { Settings, X, FileUp, FileDown, FolderOpen, ScrollText } from "lucide-vue-next";
import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
import { readTextFile, writeTextFile } from "@tauri-apps/plugin-fs";
import {
  speak,
  stop,
  getVoices,
  previewVoice,
  isSpeaking as ttsIsSpeaking,
  isInitialized,
  pauseSpeaking,
  resumeSpeaking,
  onSpeechEvent,
  isTtsError,
  MAX_TEXT_LENGTH,
} from "tauri-plugin-tts-api";

const engine = ref("edge");
const text = ref("你好，这是使用 tauri-plugin-tts 与 Edge 在线语音实现的语音合成演示。");
const systemLanguage = ref("");
const systemVoiceId = ref("");
const edgeLanguage = ref("zh-CN");
const edgeVoices = ref([]);
const edgeVoiceShort = ref("");
const rate = ref(1);
const pitch = ref(1);
const volume = ref(1);
const queueMode = ref("flush");
const voices = ref([]);
const loading = ref(false);
const ready = ref(false);
const speaking = ref(false);
const errors = ref([]);
const events = ref([]);
const toast = ref(null);
const settingsOpen = ref(false);
const draftText = ref(text.value);
const currentFilePath = ref("");
const logOpen = ref(false);


function openSettings() {
  draftText.value = text.value;
  settingsOpen.value = true;
}

function closeSettings() {
  settingsOpen.value = false;
}

let unlisteners = [];
let toastTimer = null;
let currentAudio = null;
let currentAudioUrl = null;

const byteLength = computed(() => {
  try {
    return new TextEncoder().encode(text.value).length;
  } catch {
    return text.value.length;
  }
});

const overLimit = computed(() => byteLength.value > MAX_TEXT_LENGTH);

const systemLanguages = computed(() => {
  const set = new Set(voices.value.map((v) => v.language));
  return Array.from(set).sort();
});

const filteredVoices = computed(() => {
  if (!systemLanguage.value) return voices.value;
  return voices.value.filter((v) => v.language === systemLanguage.value);
});

const edgeLanguages = computed(() => {
  const set = new Set(edgeVoices.value.map((v) => v.locale));
  return Array.from(set).filter(Boolean).sort();
});

const edgeFilteredVoices = computed(() => {
  if (!edgeLanguage.value) return edgeVoices.value;
  return edgeVoices.value.filter((v) => v.locale === edgeLanguage.value);
});

const edgeLanguagesOptions = computed(() => {
  const list = edgeLanguages.value;
  if (edgeLanguage.value && !list.includes(edgeLanguage.value)) {
    return [edgeLanguage.value, ...list];
  }
  return list;
});

const isDesktop = computed(() =>
  typeof window === "undefined"
    ? true
    : !/Android|iPhone|iPad/i.test(navigator.userAgent)
);

function showToast(message, type = "info") {
  toast.value = { message, type };
  if (toastTimer) clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (toast.value = null), 4000);
}

function formatTime() {
  return new Date().toLocaleTimeString();
}

function pushError(msg) {
  errors.value.unshift(`${formatTime()}  ${msg}`);
  if (errors.value.length > 30) errors.value.pop();
}

function describeError(e) {
  if (isTtsError(e)) return `[${e.code}] ${e.message}`;
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  return String(e);
}

function toPercent(value) {
  return Math.round((Number(value) - 1) * 100);
}

function toEdgeSigned(value) {
  const p = Math.round((Number(value) - 1) * 100);
  return p >= 0 ? `+${p}%` : `${p}%`;
}

const chunks = ref([]);
const activeChunk = ref(-1);
const activeChar = ref(0);
const reading = ref(false);
let chunkAudio = null;
let chunkAudioUrl = null;
let playGen = 0;
function splitToChunks(str) {
  const result = [];
  const normalized = str.replace(/\r\n/g, "\n").replace(/\r/g, "\n");
  const paragraphs = normalized.split("\n");
  let paraIndex = 0;
  for (const para of paragraphs) {
    const trimmed = para.trim();
    if (!trimmed) { paraIndex++; continue; }
    const sentences = trimmed.match(/[^。！？!?；;]+[。！？!?；;]?/g) || [trimmed];
    let first = true;
    for (const s of sentences) {
      const t = s.trim();
      if (!t) continue;
      if (t.length > 180) {
        let start = 0;
        while (start < t.length) {
          result.push({ text: t.slice(start, start + 180), para: paraIndex, newline: first });
          first = false;
          start += 180;
        }
      } else {
        result.push({ text: t, para: paraIndex, newline: first });
        first = false;
      }
    }
    paraIndex++;
  }
  return result;
}

function updateChunks() {
  if (reading.value) return;
  chunks.value = splitToChunks(text.value);
  activeChunk.value = -1;
  activeChar.value = 0;
}

function charProgress() {
  if (!chunkAudio || !chunkAudio.duration || !isFinite(chunkAudio.duration)) {
    return 0;
  }
  const idx = activeChunk.value;
  if (idx < 0 || idx >= chunks.value.length) return 0;
  const ratio = chunkAudio.currentTime / chunkAudio.duration;
  return Math.min(1, Math.max(0, ratio)) * chunks.value[idx].text.length;
}

async function playChunk(index, gen) {
  if (gen !== playGen) return;
  if (index >= chunks.value.length) {
    reading.value = false;
    speaking.value = false;
    activeChunk.value = -1;
    activeChar.value = 0;
    events.value.unshift({
      time: formatTime(),
      type: "edge:finish",
      id: edgeVoiceShort.value,
      extra: `共 ${chunks.value.length} 段`,
    });
    trimEvents();
    cleanupChunkAudio();
    return;
  }
  activeChunk.value = index;
  activeChar.value = 0;
  try {
    const found = edgeVoices.value.find(
      (v) => v.short_name === edgeVoiceShort.value
    );
    const res = await invoke("edge_synthesize", {
      text: chunks.value[index].text,
      voice: found.short_name,
      rate: toPercent(rate.value),
      pitch: toPercent(pitch.value),
      volume: toPercent(volume.value),
    });
    if (gen !== playGen) return;
    const buffer = new Uint8Array(res.audio);
    const blob = new Blob([buffer], { type: res.mime || "audio/mpeg" });
    cleanupChunkAudio();
    chunkAudioUrl = URL.createObjectURL(blob);
    chunkAudio = new Audio(chunkAudioUrl);
    chunkAudio.ontimeupdate = () => {
      if (gen !== playGen) return;
      activeChar.value = charProgress();
    };
    chunkAudio.onended = () => {
      if (gen !== playGen) return;
      playChunk(index + 1, gen);
    };
    chunkAudio.onerror = () => {
      if (gen !== playGen) return;
      reading.value = false;
      speaking.value = false;
      pushError(`第 ${index + 1} 段播放失败`);
    };
    await chunkAudio.play();
  } catch (e) {
    if (gen !== playGen) return;
    reading.value = false;
    speaking.value = false;
    const msg = describeError(e);
    pushError(`第 ${index + 1} 段合成失败：${msg}`);
    showToast(msg, "error");
    cleanupChunkAudio();
  }
}

async function speakLongEdge() {
  if (!edgeVoiceShort.value) {
    showToast("请先选择一个 Edge 音色", "warn");
    return;
  }
  const found = edgeVoices.value.find(
    (v) => v.short_name === edgeVoiceShort.value
  );
  if (!found) {
    showToast("所选音色不存在", "warn");
    return;
  }
  stopAudio();
  stopLongRead();
  chunks.value = splitToChunks(text.value);
  if (chunks.value.length === 0) {
    showToast("请输入要朗读的文本", "warn");
    return;
  }
  const gen = ++playGen;
  reading.value = true;
  speaking.value = true;
  events.value.unshift({
    time: formatTime(),
    type: "edge:start",
    id: edgeVoiceShort.value,
    extra: `${chunks.value.length} 段`,
  });
  trimEvents();
  await playChunk(0, gen);
}

function stopLongRead() {
  playGen++;
  reading.value = false;
  activeChunk.value = -1;
  activeChar.value = 0;
  cleanupChunkAudio();
}

function cleanupChunkAudio() {
  if (chunkAudio) {
    try {
      chunkAudio.pause();
    } catch {
      /* ignore */
    }
    chunkAudio.ontimeupdate = null;
    chunkAudio.onended = null;
    chunkAudio.onerror = null;
  }
  chunkAudio = null;
  if (chunkAudioUrl) {
    URL.revokeObjectURL(chunkAudioUrl);
    chunkAudioUrl = null;
  }
}

function chunkClass(i) {
  if (i === activeChunk.value) return "chunk active";
  if (i < activeChunk.value) return "chunk done";
  return "chunk";
}

async function loadSystemEngine() {
  try {
    const info = await isInitialized();
    ready.value = info.initialized;
    if (!info.initialized) {
      showToast("系统 TTS 引擎未就绪", "warn");
    }
    voices.value = await getVoices();
    if (voices.value.length === 0) {
      showToast(isDesktop.value ? "未检测到系统语音包" : "系统语音尚未加载", "warn");
    } else if (!voices.value.some((v) => v.id === systemVoiceId.value)) {
      const zh = voices.value.filter((v) => (v.language || "").startsWith("zh"));
      const pick = zh[0] || voices.value[0];
      systemVoiceId.value = pick.id;
      if ((pick.language || "").startsWith("zh")) systemLanguage.value = pick.language;
    }
  } catch (e) {
    const msg = describeError(e);
    pushError(msg);
    showToast(msg, "error");
  }
}

async function loadEdgeVoices() {
  try {
    const list = await invoke("edge_list_voices");
    edgeVoices.value = list;
    if (list.length === 0) {
      showToast("Edge 语音列表为空，请检查网络", "warn");
    }
    if (list.length > 0 && !list.some((v) => v.short_name === edgeVoiceShort.value)) {
      const zh = list.filter((v) => v.locale === "zh-CN");
      edgeVoiceShort.value = zh.length > 0 ? zh[0].short_name : list[0].short_name;
    } else if (list.length === 0) {
      edgeVoiceShort.value = "";
    }
  } catch (e) {
    const msg = `Edge 语音列表加载失败：${describeError(e)}`;
    pushError(msg);
    showToast(msg, "error");
  }
}

async function loadAll() {
  loading.value = true;
  try {
    await Promise.all([loadSystemEngine(), loadEdgeVoices()]);
  } finally {
    loading.value = false;
  }
}

async function doSpeak() {
  if (!text.value.trim()) {
    showToast("请输入要朗读的文本", "warn");
    return;
  }
  if (overLimit.value) {
    showToast(`文本超过 ${MAX_TEXT_LENGTH} 字节上限`, "warn");
    return;
  }
  if (engine.value === "edge") {
    await speakLongEdge();
  } else {
    await speakSystem();
  }
}

async function speakSystem() {
  try {
    const res = await speak({
      text: text.value,
      language: systemLanguage.value || null,
      voiceId: systemVoiceId.value || null,
      rate: Number(rate.value),
      pitch: Number(pitch.value),
      volume: Number(volume.value),
      queueMode: queueMode.value,
    });
    if (res.warning) showToast(res.warning, "warn");
  } catch (e) {
    const msg = describeError(e);
    pushError(msg);
    showToast(msg, "error");
  }
}

async function speakEdge() {
  if (!edgeVoiceShort.value) {
    showToast("请先选择一个 Edge 音色", "warn");
    return;
  }
  try {
    const found = edgeVoices.value.find(
      (v) => v.short_name === edgeVoiceShort.value
    );
    if (!found) {
      showToast("所选音色不存在", "warn");
      return;
    }
    showToast("正在合成语音…");
    const res = await invoke("edge_synthesize", {
      text: text.value,
      voice: found.short_name,
      rate: toPercent(rate.value),
      pitch: toPercent(pitch.value),
      volume: toPercent(volume.value),
    });

    const buffer = new Uint8Array(res.audio);
    const blob = new Blob([buffer], { type: res.mime || "audio/mpeg" });
    stopAudio();
    currentAudioUrl = URL.createObjectURL(blob);
    currentAudio = new Audio(currentAudioUrl);
    currentAudio.onplay = () => {
      speaking.value = true;
      events.value.unshift({
        time: formatTime(),
        type: "edge:start",
        id: edgeVoiceShort.value,
        extra: "",
      });
      trimEvents();
    };
    currentAudio.onended = () => {
      speaking.value = false;
      events.value.unshift({
        time: formatTime(),
        type: "edge:finish",
        id: edgeVoiceShort.value,
        extra: "",
      });
      trimEvents();
      cleanupAudioUrl();
    };
    currentAudio.onerror = () => {
      speaking.value = false;
      pushError("音频播放失败");
    };
    await currentAudio.play();
  } catch (e) {
    const msg = describeError(e);
    pushError(msg);
    showToast(msg, "error");
  }
}

function trimEvents() {
  if (events.value.length > 50) events.value.length = 50;
}

function cleanupAudioUrl() {
  if (currentAudioUrl) {
    URL.revokeObjectURL(currentAudioUrl);
    currentAudioUrl = null;
  }
  currentAudio = null;
}

function stopAudio() {
  if (currentAudio) {
    try {
      currentAudio.pause();
      currentAudio.currentTime = 0;
    } catch {
      /* ignore */
    }
  }
  cleanupAudioUrl();
}

async function doStop() {
  stopAudio();
  stopLongRead();
  speaking.value = false;
  if (engine.value === "system") {
    try {
      await stop();
    } catch (e) {
      const msg = describeError(e);
      pushError(msg);
      showToast(msg, "error");
    }
  }
}

async function doPreview() {
  if (engine.value === "edge") {
    await speakEdge();
    return;
  }
  const voice = filteredVoices.value.find((v) => v.id === systemVoiceId.value);
  if (!voice) {
    showToast("请先选择音色", "warn");
    return;
  }
  try {
    const res = await previewVoice({ voiceId: voice.id });
    if (!res.success) showToast(`无法预览：${voice.name} 未安装`, "warn");
  } catch (e) {
    showToast(describeError(e), "error");
  }
}

async function doPause() {
  if (engine.value === "edge") {
    if (currentAudio) currentAudio.pause();
    if (chunkAudio) chunkAudio.pause();
    speaking.value = false;
    return;
  }
  try {
    const res = await pauseSpeaking();
    if (!res.success) showToast(res.reason || "当前平台不支持暂停", "warn");
  } catch (e) {
    showToast(describeError(e), "error");
  }
}

async function doResume() {
  if (engine.value === "edge") {
    if (currentAudio) currentAudio.play();
    if (chunkAudio && reading.value) chunkAudio.play();
    speaking.value = true;
    return;
  }
  try {
    const res = await resumeSpeaking();
    if (!res.success) showToast(res.reason || "当前平台不支持恢复", "warn");
  } catch (e) {
    showToast(describeError(e), "error");
  }
}

async function refreshSpeakingState() {
  try {
    if (engine.value === "edge") {
      speaking.value = !!(currentAudio && !currentAudio.paused);
    } else {
      speaking.value = await ttsIsSpeaking();
    }
  } catch {
    /* ignore */
  }
}

function resetDefaults() {
  rate.value = 1;
  pitch.value = 1;
  volume.value = 1;
}

function onSystemLanguageChange() {
  systemVoiceId.value = "";
}

async function subscribeEvents() {
  const types = [
    "speech:start",
    "speech:finish",
    "speech:cancel",
    "speech:error",
    "speech:pause",
    "speech:resume",
    "speech:interrupted",
    "speech:backgroundPause",
  ];
  for (const type of types) {
    const unlisten = await onSpeechEvent(type, (event) => {
      events.value.unshift({
        time: formatTime(),
        type,
        id: event.id,
        extra: event.error || event.reason || "",
      });
      trimEvents();
      if (engine.value === "system") refreshSpeakingState();
    });
    unlisteners.push(unlisten);
  }
}

watch(engine, () => {
  speaking.value = false;
  stopAudio();
  stopLongRead();
  refreshSpeakingState();
});

watch(text, () => {
  updateChunks();
});

function fileName(p) {
  if (!p) return "";
  const idx = Math.max(p.lastIndexOf("/"), p.lastIndexOf("\\"));
  return idx >= 0 ? p.slice(idx + 1) : p;
}

function applyText() {
  text.value = draftText.value;
  updateChunks();
  closeSettings();
}

async function importTxt() {
  try {
    const path = await openDialog({
      multiple: false,
      filters: [{ name: "文本文件", extensions: ["txt"] }],
    });
    if (!path) return;
    const content = await readTextFile(path);
    draftText.value = content;
    currentFilePath.value = path;
    showToast(`已导入 ${fileName(path)}`);
  } catch (e) {
    const msg = `读取 TXT 失败：${describeError(e)}`;
    pushError(msg);
    showToast(msg, "error");
  }
}

async function saveAsTxt() {
  try {
    const path = await saveDialog({
      defaultPath: currentFilePath.value || "speech.txt",
      filters: [{ name: "文本文件", extensions: ["txt"] }],
    });
    if (!path) return;
    await writeTextFile(path, draftText.value);
    currentFilePath.value = path;
    showToast(`已另存为 ${fileName(path)}`);
  } catch (e) {
    const msg = `另存 TXT 失败：${describeError(e)}`;
    pushError(msg);
    showToast(msg, "error");
  }
}

async function exportTxt() {
  try {
    if (!currentFilePath.value) {
      await saveAsTxt();
      return;
    }
    await writeTextFile(currentFilePath.value, draftText.value);
    showToast(`已保存到 ${fileName(currentFilePath.value)}`);
  } catch (e) {
    const msg = `保存 TXT 失败：${describeError(e)}`;
    pushError(msg);
    showToast(msg, "error");
  }
}

function onKeydown(e) {
  if (e.key === "Escape" && settingsOpen.value) closeSettings();
}

async function loadDefaultText() {
  try {
    const content = await invoke("load_default_text");
    if (content && content.trim()) {
      text.value = content;
      draftText.value = content;
      currentFilePath.value = "";
    }
  } catch (e) {
    pushError(`默认文本加载失败：${describeError(e)}`);
  }
}

onMounted(async () => {
  window.addEventListener("keydown", onKeydown);
  await subscribeEvents();
  await loadAll();
  await loadDefaultText();
  updateChunks();
  await refreshSpeakingState();
});

onUnmounted(() => {
  window.removeEventListener("keydown", onKeydown);
  unlisteners.forEach((fn) => fn());
  unlisteners = [];
  stopAudio();
  stopLongRead();
  if (toastTimer) clearTimeout(toastTimer);
});
</script>

<template>
  <div class="app">
    <header class="hero">
      <div class="hero-text">
        <h1>TTS 语音合成</h1>
        <p>系统原生 TTS 与 Edge 在线 TTS 双引擎演示</p>
      </div>
      <div class="status-group">
        <span class="pill" :class="speaking ? 'live' : 'idle'">
          {{ speaking ? "正在播放" : "空闲" }}
        </span>
        <button class="ghost" :disabled="loading" @click="loadAll">
          {{ loading ? "加载中…" : "刷新音色" }}
        </button>
        <button class="icon-btn" title="日志" @click="logOpen = true">
          <ScrollText :size="18" />
        </button>
        <button class="icon-btn" title="设置" @click="openSettings">
          <Settings :size="18" />
        </button>
      </div>
    </header>

    <div class="engine-switch">
      <button :class="{ active: engine === 'edge' }" @click="engine = 'edge'">
        Edge 在线（400+ 音色）
      </button>
      <button :class="{ active: engine === 'system' }" @click="engine = 'system'">
        系统原生（{{ voices.length }} 音色）
      </button>
    </div>

    <main class="grid">
      <section class="card reader-card">
        <div class="reader-toolbar">
          <div class="engine-badge" :class="engine === 'edge' ? 'edge' : 'system'">
            {{ engine === "edge" ? "Edge 在线" : "系统原生" }}
            <span v-if="engine === 'edge' && edgeVoiceShort" class="badge-sub">{{ edgeVoiceShort }}</span>
            <span v-else-if="engine === 'system'" class="badge-sub">
              {{ systemVoiceId ? (filteredVoices.find(v => v.id === systemVoiceId)?.name || "自动") : "自动" }}
            </span>
          </div>
          <span class="reader-title">语音跟随阅读</span>
          <span class="reader-progress" v-if="reading">
            第 {{ activeChunk + 1 }} / {{ chunks.length }} 段
          </span>
          <span class="reader-progress idle" v-else-if="chunks.length">
            共 {{ chunks.length }} 段
          </span>
        </div>

        <div class="reader-body" v-if="chunks.length">
          <template v-for="(chunk, i) in chunks" :key="i">
            <span v-if="chunk.newline && i > 0" class="para-break"></span>
            <span :class="chunkClass(i)">
              <span v-if="i === activeChunk"><span class="spoken">{{ chunk.text.slice(0, Math.floor(activeChar)) }}</span><span class="unspoken">{{ chunk.text.slice(Math.floor(activeChar)) }}</span></span>
              <span v-else>{{ chunk.text }}</span>
            </span>
          </template>
        </div>
        <div class="reader-body" v-else>
          <span class="muted">还没有文本，点击右上角齿轮在设置中添加或导入 TXT。</span>
        </div>

        <div class="actions reader-actions">
          <button class="primary" @click="doSpeak">播放</button>
          <button class="danger" @click="doStop">停止</button>
          <button class="ghost" @click="doPause">暂停</button>
          <button class="ghost" @click="doResume">恢复</button>
          <button class="ghost" @click="openSettings">编辑文本</button>
        </div>
        <p class="hint" v-if="engine === 'system'">
          系统引擎的暂停 / 恢复仅 iOS 支持；Edge 引擎使用浏览器音频播放。
        </p>
        <p class="hint" v-else>
          Edge 长文会按句子切分为 {{ chunks.length }} 段，逐句合成边读边高亮。
        </p>
      </section>

    </main>

    <transition name="fade">
      <div v-if="toast" class="toast" :class="toast.type">{{ toast.message }}</div>
    </transition>

    <transition name="modal">
      <div v-if="settingsOpen" class="modal-mask" @click.self="closeSettings">
        <div class="modal">
          <div class="modal-head">
            <h2>设置</h2>
            <button class="icon-btn" title="关闭" @click="closeSettings">
              <X :size="18" />
            </button>
          </div>
          <div class="modal-body">
            <div class="field">
              <label class="field-label">
                朗读文本
                <span class="counter">{{ fileName(currentFilePath) || "未关联文件" }}</span>
              </label>
              <textarea
                v-model="draftText"
                rows="8"
                placeholder="在此输入或导入要朗读的文本…"
              ></textarea>
              <div class="btn-row txt-tools">
                <button class="ghost small" @click="importTxt">
                  <FileUp :size="14" /> 导入 TXT
                </button>
                <button class="ghost small" @click="exportTxt">
                  <FileDown :size="14" /> 保存
                </button>
                <button class="ghost small" @click="saveAsTxt">
                  <FolderOpen :size="14" /> 另存为
                </button>
              </div>
              <p class="hint">已编辑 {{ draftText.length }} 字符，点“应用文本并关闭”生效。</p>
            </div>

            <div class="field">
              <label class="field-label">语音引擎</label>
              <div class="segment">
                <button :class="{ active: engine === 'edge' }" @click="engine = 'edge'">Edge 在线</button>
                <button :class="{ active: engine === 'system' }" @click="engine = 'system'">系统原生</button>
              </div>
            </div>

            <template v-if="engine === 'edge'">
              <div class="field">
                <label class="field-label" for="elang">语言（locale）</label>
                <select id="elang" v-model="edgeLanguage">
                  <option value="">全部语言</option>
                  <option v-for="lang in edgeLanguagesOptions" :key="lang" :value="lang">{{ lang }}</option>
                </select>
              </div>
              <div class="field">
                <label class="field-label" for="evoice">音色</label>
                <select id="evoice" v-model="edgeVoiceShort">
                  <option value="">请选择音色</option>
                  <option v-for="voice in edgeFilteredVoices" :key="voice.short_name" :value="voice.short_name">
                    {{ voice.short_name }} · {{ voice.gender || "-" }} · {{ voice.locale }}
                  </option>
                </select>
                <p class="hint" v-if="edgeFilteredVoices.length === 0">该语言暂无音色，请切换语言或刷新。</p>
              </div>
            </template>

            <template v-else>
              <div class="field">
                <label class="field-label">引擎状态 <b>{{ ready ? "就绪" : "未就绪" }}</b></label>
              </div>
              <div class="field">
                <label class="field-label" for="lang">语言（locale）</label>
                <select id="lang" v-model="systemLanguage" @change="onSystemLanguageChange">
                  <option value="">自动（按音色或系统默认）</option>
                  <option v-for="lang in systemLanguages" :key="lang" :value="lang">{{ lang }}</option>
                </select>
              </div>
              <div class="field">
                <label class="field-label" for="voice">音色</label>
                <select id="voice" v-model="systemVoiceId" :disabled="filteredVoices.length === 0">
                  <option value="">自动选择</option>
                  <option v-for="voice in filteredVoices" :key="voice.id" :value="voice.id">
                    {{ voice.name }} — {{ voice.language }}
                  </option>
                </select>
              </div>
            </template>

            <div class="field">
              <label class="field-label">语速 <b>{{ Number(rate).toFixed(2) }}</b></label>
              <input v-model="rate" type="range" min="0.1" max="4" step="0.05" />
            </div>
            <div class="field">
              <label class="field-label">音调 <b>{{ Number(pitch).toFixed(2) }}</b></label>
              <input v-model="pitch" type="range" min="0.5" max="2" step="0.05" />
            </div>
            <div class="field">
              <label class="field-label">音量 <b>{{ Number(volume).toFixed(2) }}</b></label>
              <input v-model="volume" type="range" min="0" max="1" step="0.05" />
            </div>

            <div class="field" v-if="engine === 'system'">
              <label class="field-label">队列模式</label>
              <div class="segment">
                <button :class="{ active: queueMode === 'flush' }" @click="queueMode = 'flush'">打断当前</button>
                <button :class="{ active: queueMode === 'add' }" @click="queueMode = 'add'">追加队列</button>
              </div>
            </div>

            <p class="hint edge-note" v-if="engine === 'edge'">
              Edge 语速/音调以百分比传给服务端：{{ toEdgeSigned(rate) }} / {{ toEdgeSigned(pitch) }}
            </p>
          </div>
          <div class="modal-foot">
            <button class="ghost small" @click="doPreview">
              {{ engine === "edge" ? "试听当前音色" : "预览所选音色" }}
            </button>
            <button class="ghost small" @click="resetDefaults">恢复默认参数</button>
            <button class="primary small" @click="applyText">应用文本并关闭</button>
          </div>
        </div>
      </div>
    </transition>
    <transition name="modal">
      <div v-if="logOpen" class="modal-mask" @click.self="logOpen = false">
        <div class="modal">
          <div class="modal-head">
            <h2>事件日志</h2>
            <button class="icon-btn" title="关闭" @click="logOpen = false">
              <X :size="18" />
            </button>
          </div>
          <div class="modal-body log-modal-body">
            <div class="log-section-head">
              <span>事件</span>
              <button class="ghost small" @click="events = []">清空</button>
            </div>
            <ul class="log">
              <li v-if="events.length === 0" class="muted">暂无事件</li>
              <li v-for="(ev, i) in events" :key="i">
                <span class="time">{{ ev.time }}</span>
                <span class="tag">{{ ev.type }}</span>
                <span v-if="ev.id" class="muted">#{{ ev.id }}</span>
                <span v-if="ev.extra" class="muted">{{ ev.extra }}</span>
              </li>
            </ul>
            <div class="log-section-head" v-if="errors.length">
              <span>错误</span>
              <button class="ghost small" @click="errors = []">清空</button>
            </div>
            <ul class="log error-log" v-if="errors.length">
              <li v-for="(err, i) in errors" :key="i">{{ err }}</li>
            </ul>
            <p class="hint" v-if="!events.length && !errors.length">暂无日志，播放或加载音色后会记录事件。</p>
          </div>
        </div>
      </div>
    </transition>  </div>
</template>

<style scoped>
:global(html), :global(body), :global(#app) {
  height: 100%;
  margin: 0;
  overflow: hidden;
}
:global(body) {
  font-family: "Segoe UI", "Microsoft YaHei", system-ui, sans-serif;
  background: radial-gradient(circle at 20% 0%, #1e293b, #0f172a 60%);
  color: #e2e8f0;
}

.app {
  height: 100%;
  display: flex;
  flex-direction: column;
  padding: 24px clamp(16px, 4vw, 40px) 20px;
  box-sizing: border-box;
  overflow: hidden;
}

.hero {
  display: flex;
  flex-wrap: wrap;
  gap: 16px;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 16px;
}

.hero h1 {
  margin: 0 0 6px;
  font-size: 26px;
  letter-spacing: 0.5px;
  background: linear-gradient(90deg, #38bdf8, #a78bfa);
  -webkit-background-clip: text;
  background-clip: text;
  color: transparent;
}

.hero p {
  margin: 0;
  color: #94a3b8;
  font-size: 14px;
}

.status-group { display: flex; align-items: center; gap: 10px; }

.pill {
  padding: 6px 12px;
  border-radius: 999px;
  font-size: 12px;
  font-weight: 600;
  border: 1px solid transparent;
}
.pill.live {
  background: rgba(56, 189, 248, 0.18);
  color: #38bdf8;
  border-color: rgba(56, 189, 248, 0.5);
  animation: pulse 1.2s infinite;
}
.pill.idle {
  background: rgba(148, 163, 184, 0.12);
  color: #cbd5e1;
  border-color: rgba(148, 163, 184, 0.3);
}

@keyframes pulse {
  0%, 100% { box-shadow: 0 0 0 0 rgba(56, 189, 248, 0.5); }
  50% { box-shadow: 0 0 0 6px rgba(56, 189, 248, 0); }
}

.engine-switch {
  display: inline-flex;
  gap: 6px;
  padding: 4px;
  margin-bottom: 20px;
  border-radius: 12px;
  background: rgba(15, 23, 42, 0.7);
  border: 1px solid rgba(148, 163, 184, 0.2);
}
.engine-switch button {
  background: transparent;
  color: #94a3b8;
  border: none;
  padding: 9px 18px;
  border-radius: 9px;
}
.engine-switch button.active {
  background: linear-gradient(135deg, rgba(56, 189, 248, 0.25), rgba(99, 102, 241, 0.25));
  color: #e0f2fe;
  box-shadow: inset 0 0 0 1px rgba(56, 189, 248, 0.4);
}

.grid {
  display: flex;
  flex-direction: column;
  gap: 18px;
  flex: 1;
  min-height: 0;
}

.card {
  background: rgba(30, 41, 59, 0.7);
  border: 1px solid rgba(148, 163, 184, 0.18);
  border-radius: 16px;
  padding: 18px;
  backdrop-filter: blur(8px);
  box-shadow: 0 10px 30px rgba(2, 6, 23, 0.4);
}

.reader-card { display: flex; flex-direction: column; gap: 12px; flex: 1; min-height: 0; }

.field-label {
  display: flex;
  justify-content: space-between;
  font-size: 13px;
  color: #cbd5e1;
  margin-bottom: 6px;
  font-weight: 600;
}
.field-label b { color: #38bdf8; }

.counter { font-weight: 500; color: #94a3b8; }
.counter.over { color: #f87171; }

textarea, select {
  width: 100%;
  box-sizing: border-box;
  background: rgba(15, 23, 42, 0.85);
  border: 1px solid rgba(148, 163, 184, 0.25);
  border-radius: 10px;
  color: #e2e8f0;
  padding: 10px 12px;
  font-size: 14px;
  outline: none;
  transition: border-color 0.2s;
}
textarea { resize: vertical; line-height: 1.6; font-family: inherit; }
textarea:focus, select:focus { border-color: #38bdf8; }

.actions { display: flex; flex-wrap: wrap; gap: 10px; }

button {
  cursor: pointer;
  border-radius: 10px;
  border: 1px solid transparent;
  padding: 9px 16px;
  font-size: 14px;
  font-weight: 600;
  transition: transform 0.1s, background 0.2s, opacity 0.2s;
}
button:active { transform: translateY(1px); }
button:disabled { opacity: 0.45; cursor: not-allowed; }

.primary { background: linear-gradient(135deg, #38bdf8, #6366f1); color: #0b1220; }
.primary:hover { filter: brightness(1.08); }
.danger { background: rgba(239, 68, 68, 0.85); color: #fff; }
.danger:hover { background: rgba(239, 68, 68, 1); }
.ghost { background: rgba(148, 163, 184, 0.12); color: #e2e8f0; border-color: rgba(148, 163, 184, 0.3); }
.ghost:hover { background: rgba(148, 163, 184, 0.22); }
.ghost.small { padding: 6px 12px; font-size: 12px; }

.settings-card { display: flex; flex-direction: column; gap: 14px; }
.field { display: flex; flex-direction: column; }
.btn-row { display: flex; gap: 10px; flex-wrap: wrap; }
input[type="range"] { width: 100%; accent-color: #38bdf8; }

.segment {
  display: flex;
  background: rgba(15, 23, 42, 0.85);
  border-radius: 10px;
  padding: 3px;
  border: 1px solid rgba(148, 163, 184, 0.25);
}
.segment button { flex: 1; background: transparent; color: #94a3b8; border: none; padding: 8px 0; }
.segment button.active { background: rgba(56, 189, 248, 0.2); color: #38bdf8; border-radius: 8px; }

.hint { margin: 0; font-size: 12px; color: #64748b; }
.edge-note { color: #64748b; }

.log { list-style: none; margin: 0; padding: 0; max-height: 260px; overflow-y: auto; font-size: 13px; }
.log li { display: flex; gap: 8px; padding: 6px 0; border-bottom: 1px dashed rgba(148, 163, 184, 0.15); }
.time { color: #64748b; flex-shrink: 0; }
.tag { color: #38bdf8; font-weight: 600; flex-shrink: 0; }
.error-log li { color: #fca5a5; border-bottom-color: rgba(239, 68, 68, 0.2); }
.muted { color: #64748b; }

.toast {
  position: fixed;
  bottom: 24px;
  left: 50%;
  transform: translateX(-50%);
  padding: 10px 18px;
  border-radius: 10px;
  font-size: 14px;
  background: rgba(30, 41, 59, 0.95);
  border: 1px solid rgba(148, 163, 184, 0.3);
  color: #e2e8f0;
  box-shadow: 0 10px 30px rgba(2, 6, 23, 0.6);
  max-width: 80vw;
}
.toast.warn { border-color: rgba(234, 179, 8, 0.6); color: #fde047; }
.toast.error { border-color: rgba(239, 68, 68, 0.6); color: #fca5a5; }

.fade-enter-active, .fade-leave-active { transition: opacity 0.25s, transform 0.25s; }
.fade-enter-from, .fade-leave-to { opacity: 0; transform: translate(-50%, 8px); }

.reader {
  margin-top: 16px;
  border: 1px solid rgba(148, 163, 184, 0.25);
  border-radius: 12px;
  background: rgba(15, 23, 42, 0.55);
  overflow: hidden;
}
.reader-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 10px 14px;
  border-bottom: 1px solid rgba(148, 163, 184, 0.15);
}
.reader-title {
  font-size: 13px;
  font-weight: 600;
  color: #94a3b8;
  letter-spacing: 0.5px;
}
.reader-progress {
  font-size: 12px;
  color: #38bdf8;
  font-weight: 600;
}
.reader-progress.idle {
  color: #64748b;
}
.reader-body {
  flex: 1;
  min-height: 120px;
  overflow-y: auto;
  padding: 16px 18px;
  line-height: 2;
  font-size: 15px;
  color: #cbd5e1;
  color: #cbd5e1;
}
.para-break { display: block; height: 0.9em; }
.reader-body .chunk {
  transition: color 0.2s ease, background 0.2s ease;
}
.reader-body .chunk.done {
  color: #64748b;
}
.reader-body .chunk.active {
  background: rgba(56, 189, 248, 0.08);
  border-radius: 4px;
  box-shadow: 0 0 0 2px rgba(56, 189, 248, 0.08);
  color: #e2e8f0;
}
.spoken {
  color: #38bdf8;
  font-weight: 600;
  transition: color 0.2s ease;
}
.unspoken {
  color: #e2e8f0;
  transition: color 0.2s ease;
}

.icon-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 38px;
  height: 38px;
  padding: 0;
  line-height: 0;
  flex: 0 0 auto;
  border-radius: 10px;
  border: 1px solid rgba(148, 163, 184, 0.3);
  background: rgba(15, 23, 42, 0.6);
  color: #cbd5e1;
  cursor: pointer;
  transition: color 0.15s ease, border-color 0.15s ease, transform 0.15s ease;
}
.icon-btn :deep(svg) {
  width: 18px;
  height: 18px;
  stroke-width: 2;
  display: block;
}
.icon-btn:hover {
  color: #38bdf8;
  border-color: rgba(56, 189, 248, 0.6);
}
.icon-btn:active { transform: scale(0.94); }

.hero-text h1 { font-size: 24px; margin: 0 0 4px; }
.hero-text p { margin: 0; }

.reader-toolbar {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
}
.engine-badge {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 5px 10px;
  border-radius: 999px;
  font-size: 12px;
  font-weight: 700;
  letter-spacing: 0.3px;
}
.engine-badge.edge {
  background: rgba(56, 189, 248, 0.15);
  color: #38bdf8;
  box-shadow: inset 0 0 0 1px rgba(56, 189, 248, 0.35);
}
.engine-badge.system {
  background: rgba(167, 139, 250, 0.15);
  color: #a78bfa;
  box-shadow: inset 0 0 0 1px rgba(167, 139, 250, 0.35);
}
.badge-sub { font-weight: 500; color: #94a3b8; }
.reader-title {
  margin-left: auto;
  font-size: 13px;
  color: #94a3b8;
  font-weight: 600;
}
.reader-actions { margin-top: 4px; }
.txt-tools { margin-top: 10px; gap: 8px; }
.txt-tools button { display: inline-flex; align-items: center; gap: 6px; }


.log-modal-body { overflow-y: auto; display: flex; flex-direction: column; gap: 10px; }
.log-section-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  font-size: 13px;
  font-weight: 600;
  color: #cbd5e1;
  padding-bottom: 6px;
  border-bottom: 1px solid rgba(148, 163, 184, 0.2);
}
.log {
  list-style: none;
  margin: 0;
  padding: 0;
  display: flex;
  flex-direction: column;
  gap: 6px;
  font-family: "Cascadia Code", Consolas, monospace;
  font-size: 12px;
  max-height: 260px;
  overflow-y: auto;
}
.log li {
  display: flex;
  gap: 8px;
  flex-wrap: wrap;
  padding: 5px 8px;
  border-radius: 6px;
  background: rgba(15, 23, 42, 0.6);
}
.log .time { color: #64748b; }
.log .tag { color: #38bdf8; font-weight: 600; }
.error-log li { color: #f87171; }
.modal-mask {
  position: fixed;
  inset: 0;
  z-index: 200;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 24px;
  background: rgba(2, 6, 23, 0.7);
  backdrop-filter: blur(4px);
}
.modal {
  width: min(520px, 100%);
  max-height: 88vh;
  display: flex;
  flex-direction: column;
  border-radius: 16px;
  background: linear-gradient(180deg, #1e293b, #172033);
  border: 1px solid rgba(148, 163, 184, 0.3);
  box-shadow: 0 24px 60px rgba(0, 0, 0, 0.5);
  overflow: hidden;
}
.modal-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 16px 20px;
  border-bottom: 1px solid rgba(148, 163, 184, 0.18);
}
.modal-head h2 { margin: 0; font-size: 18px; }
.modal-body {
  padding: 18px 20px;
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  gap: 14px;
}
.modal-foot {
  display: flex;
  align-items: center;
  gap: 10px;
  justify-content: flex-end;
  padding: 14px 20px;
  border-top: 1px solid rgba(148, 163, 184, 0.18);
  background: rgba(15, 23, 42, 0.5);
}
.primary.small, .ghost.small { padding: 8px 14px; }

.modal-enter-active, .modal-leave-active {
  transition: opacity 0.2s ease;
}
.modal-enter-active .modal, .modal-leave-active .modal {
  transition: transform 0.2s ease;
}
</style>

