// SPDX-License-Identifier: Apache-2.0
// App state and actions. One module-level reactive object: the app is small
// enough not to need a store library.
import { reactive, computed } from "vue";
import { toast } from "@deputyos-ce/ui/src/toast";
import { api, sendMessage, uploadFile, HttpError, type Attachment, type ChatInfo, type Conversation, type Message } from "./api";
import { t } from "./i18n";
import { formatSize } from "./lib/format";

export interface UiMessage extends Message {
  /** Shown before the server confirmed it. */
  local?: boolean;
  /** The reply being written. */
  streaming?: boolean;
}

export interface PendingFile {
  key: number;
  file: File;
  progress: number;
  status: "uploading" | "done" | "error";
  error?: string;
  attachment?: Attachment;
  preview?: string;
  controller: AbortController;
}

export const state = reactive({
  info: null as ChatInfo | null,
  infoState: "loading" as "loading" | "ok" | "error",
  conversations: [] as Conversation[],
  conversationsLoaded: false,
  currentId: null as string | null,
  messages: [] as UiMessage[],
  messagesLoading: false,
  /** The conversation whose reply is streaming. */
  streamingId: null as string | null,
  draft: "",
  files: [] as PendingFile[],
  /** The attachment open in the viewer. */
  viewing: null as Attachment | null,
  /** Incremented to ask the composer to take focus. */
  focusComposer: 0,
});

let controller: AbortController | null = null;
let listening = false;
let fileKey = 0;

export const current = computed(() => state.conversations.find((c) => c.id === state.currentId) ?? null);
export const uploading = computed(() => state.files.some((f) => f.status === "uploading"));
export const canSend = computed(
  () =>
    !!state.info?.ready &&
    !state.streamingId &&
    !uploading.value &&
    (state.draft.trim().length > 0 || state.files.some((f) => f.status === "done")),
);

// --- Routing: #/c/<id> -------------------------------------------------------

function idFromHash(): string | null {
  const match = /^#\/c\/(.+)$/.exec(location.hash);
  return match ? decodeURIComponent(match[1]) : null;
}

function setHash(id: string | null) {
  const hash = id ? `#/c/${encodeURIComponent(id)}` : "";
  if (location.hash !== hash) history.replaceState(null, "", `${location.pathname}${location.search}${hash}`);
}

// --- Loading -----------------------------------------------------------------

export async function boot() {
  state.infoState = "loading";
  try {
    const [info] = await Promise.all([api.info(), refreshConversations()]);
    state.info = info;
    state.infoState = "ok";
  } catch {
    state.infoState = "error";
    return;
  }
  // `?draft=`: a new conversation with the prompt
  // typed in, never sent on its own.
  const params = new URLSearchParams(location.search);
  const draft = params.get("draft");
  const id = idFromHash();
  if (draft) {
    setHash(null);
    state.currentId = null;
    state.messages = [];
    state.draft = draft.slice(0, 8000);
    state.focusComposer++;
    params.delete("draft");
    const query = params.toString();
    history.replaceState(null, "", `${location.pathname}${query ? `?${query}` : ""}${location.hash}`);
  } else if (id && state.conversations.some((c) => c.id === id)) await select(id);
  else setHash(null);
  if (listening) return;
  listening = true;
  window.addEventListener("hashchange", () => {
    const next = idFromHash();
    if (next !== state.currentId) void select(next);
  });
}

export async function refreshConversations() {
  try {
    state.conversations = await api.conversations();
  } finally {
    state.conversationsLoaded = true;
  }
}

let loadToken = 0;
async function loadMessages(id: string) {
  const token = ++loadToken;
  state.messagesLoading = true;
  try {
    const messages = await api.messages(id);
    if (token === loadToken && state.currentId === id) state.messages = messages;
  } catch {
    if (token === loadToken) toast(t("toast.loadFailed"), "error");
  } finally {
    if (token === loadToken) state.messagesLoading = false;
  }
}

/**
 * After a stop or a broken stream the server may still be storing the reply
 * for a moment: reload, and if the reply isn't there yet, look again a few
 * times. This only reads; nothing is sent again.
 */
async function reloadAfterBreak(id: string) {
  for (const wait of [0, 400, 900, 1600]) {
    if (wait) await new Promise((r) => setTimeout(r, wait));
    if (state.currentId !== id) return;
    await loadMessages(id);
    if (state.messages.at(-1)?.role !== "user") return;
  }
}

export async function select(id: string | null) {
  if (id === state.currentId && (id === null || state.messages.length)) return;
  state.currentId = id;
  state.messages = [];
  setHash(id);
  if (id) await loadMessages(id);
}

export function newChat() {
  void select(null);
  state.focusComposer++;
}

export async function rename(id: string, title: string) {
  const clean = title.trim();
  const conv = state.conversations.find((c) => c.id === id);
  if (!conv || !clean || clean === conv.title) return;
  const before = conv.title;
  conv.title = clean;
  try {
    Object.assign(conv, await api.renameConversation(id, clean));
  } catch {
    conv.title = before;
    toast(t("toast.renameFailed"), "error");
  }
}

export async function remove(id: string) {
  try {
    await api.deleteConversation(id);
  } catch {
    toast(t("toast.deleteFailed"), "error");
    return;
  }
  state.conversations = state.conversations.filter((c) => c.id !== id);
  if (state.currentId === id) {
    if (state.streamingId === id) controller?.abort();
    await select(null);
  }
}

// --- Attachments -----------------------------------------------------------

export type AcceptMode = "all" | "images" | "files" | "none";

/** What the attach button may pick. Images still count as files when only files are accepted. */
export const acceptMode = computed<AcceptMode>(() => {
  const accepts = state.info?.accepts;
  if (!accepts) return "none";
  if (accepts.files) return accepts.images ? "all" : "files";
  return accepts.images ? "images" : "none";
});

export function addFiles(list: Iterable<File>) {
  const accepts = state.info?.accepts;
  if (!accepts || !state.info?.ready) return;
  for (const file of list) {
    const image = file.type.startsWith("image/");
    if (acceptMode.value === "none") {
      toast(t("composer.noAttachments"), "error");
      return;
    }
    if (acceptMode.value === "images" && !image) {
      toast(t("composer.imagesOnly", { name: file.name }), "error");
      continue;
    }
    if (accepts.max_upload_bytes > 0 && file.size > accepts.max_upload_bytes) {
      toast(t("composer.tooLarge", { name: file.name, max: formatSize(accepts.max_upload_bytes) }), "error");
      continue;
    }
    const pending = reactive<PendingFile>({
      key: ++fileKey,
      file,
      progress: 0,
      status: "uploading",
      preview: image ? URL.createObjectURL(file) : undefined,
      controller: new AbortController(),
    });
    state.files.push(pending);
    uploadFile(file, (p) => (pending.progress = p), pending.controller.signal).then(
      (attachment) => {
        pending.attachment = attachment;
        pending.status = "done";
        pending.progress = 1;
      },
      (err: unknown) => {
        if (err instanceof DOMException && err.name === "AbortError") return;
        pending.status = "error";
        pending.error =
          err instanceof HttpError && err.status === 413
            ? t("composer.tooLarge", { name: file.name, max: formatSize(accepts.max_upload_bytes) })
            : t("composer.uploadFailed", { name: file.name });
      },
    );
  }
}

export function removeFile(key: number) {
  const index = state.files.findIndex((f) => f.key === key);
  if (index < 0) return;
  const [file] = state.files.splice(index, 1);
  file.controller.abort();
  if (file.preview) URL.revokeObjectURL(file.preview);
}

function clearFiles() {
  for (const file of state.files) if (file.preview) URL.revokeObjectURL(file.preview);
  state.files = [];
}

// --- Sending ---------------------------------------------------------------

/**
 * Send the draft. The contract: a message is never sent twice. If the server
 * refuses it (an HTTP error), the draft comes back to the composer. If the
 * stream breaks or is stopped, the conversation is reloaded instead.
 */
export async function send(textOverride?: string) {
  const text = (textOverride ?? state.draft).trim();
  const ready = state.files.filter((f) => f.status === "done");
  if (!state.info?.ready || state.streamingId || uploading.value) return;
  if (!text && !ready.length) return;

  let id = state.currentId;
  if (!id) {
    try {
      const conv = await api.createConversation();
      state.conversations.unshift(conv);
      id = conv.id;
      state.currentId = id;
      state.messages = [];
      setHash(id);
    } catch {
      toast(t("toast.sendFailed"), "error");
      return;
    }
  }

  const keptDraft = state.draft;
  const keptFiles = state.files;
  const attachments = ready.map((f) => f.attachment!);
  const now = new Date().toISOString();
  const user: UiMessage = reactive({ id: `local-${now}`, role: "user", text, attachments, at: now, local: true });
  const reply: UiMessage = reactive({ id: `reply-${now}`, role: "assistant", text: "", attachments: [], at: now, streaming: true });
  const messages = state.messages;
  messages.push(user, reply);
  state.draft = "";
  state.files = [];
  state.streamingId = id;
  controller = new AbortController();
  const ours = controller;

  // Deltas arrive faster than the screen refreshes; apply them once per frame.
  let buffered = "";
  let frame = 0;
  const flush = () => {
    frame = 0;
    reply.text += buffered;
    buffered = "";
  };

  let confirmed = false;
  try {
    await sendMessage(
      id,
      { text, attachments: attachments.map((a) => a.id) },
      {
        user(message) {
          confirmed = true;
          Object.assign(user, message, { local: false });
        },
        delta(part) {
          buffered += part;
          frame ||= requestAnimationFrame(flush);
        },
        done(message) {
          if (frame) cancelAnimationFrame(frame);
          flush();
          Object.assign(reply, message, { streaming: false });
        },
      },
      ours.signal,
    );
    for (const f of keptFiles) if (f.preview) URL.revokeObjectURL(f.preview);
  } catch (err) {
    if (frame) cancelAnimationFrame(frame);
    const stopped = ours.signal.aborted;
    const refused = err instanceof HttpError;
    if (refused) {
      // Never reached the agent: give the text and files back.
      messages.splice(messages.indexOf(user), 2);
      if (!state.draft) state.draft = keptDraft;
      if (!state.files.length) state.files = keptFiles;
      toast(t("toast.sendFailed"), "error");
    } else {
      reply.streaming = false;
      if (!stopped) toast(t("toast.interrupted"), "error");
      if (state.currentId === id) await reloadAfterBreak(id);
      // The message may never have arrived: offer the text again (not resent).
      const arrived = confirmed || state.messages.some((m) => m.role === "user" && m.text === text && !m.local);
      if (!arrived && state.currentId === id) {
        if (!state.draft) state.draft = keptDraft;
        if (!state.files.length) state.files = keptFiles;
      } else for (const f of keptFiles) if (f.preview) URL.revokeObjectURL(f.preview);
    }
  } finally {
    if (controller === ours) controller = null;
    state.streamingId = null;
    void refreshConversations().catch(() => undefined);
  }
}

export function stop() {
  controller?.abort();
}

/** "Try again" on an error reply: the question goes back in the composer. */
export function retry(errorMessage: UiMessage) {
  const index = state.messages.indexOf(errorMessage);
  const question = [...state.messages.slice(0, index)].reverse().find((m) => m.role === "user");
  if (question) state.draft = question.text;
  state.focusComposer++;
}

export function useSuggestion(prompt: string) {
  state.draft = prompt;
  state.focusComposer++;
}

export { clearFiles };
