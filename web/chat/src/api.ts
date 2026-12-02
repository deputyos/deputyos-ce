// SPDX-License-Identifier: Apache-2.0
// The wizard chat API (served by ce-wizard under /api/chat).
// Same origin; the owner session cookie authenticates every request.

export interface ChatInfo {
  platform: { id: string; name: string };
  ready: boolean;
  setup_url: string;
  accepts: { images: boolean; files: boolean; max_upload_bytes: number };
  streaming: boolean;
}

export interface Conversation {
  id: string;
  title: string;
  created_at: string;
  updated_at: string;
  message_count: number;
}

export interface Attachment {
  id: string;
  name: string;
  mime: string;
  size: number;
  url: string;
}

export interface Message {
  id: string;
  role: "user" | "assistant" | "error";
  text: string;
  attachments: Attachment[];
  at: string;
}

export class HttpError extends Error {
  constructor(
    public status: number,
    message: string,
  ) {
    super(message);
  }
}

const BASE = "/api/chat";

async function request<T>(path: string, init: RequestInit = {}): Promise<T> {
  const headers = new Headers(init.headers);
  if (init.body && typeof init.body === "string") headers.set("Content-Type", "application/json");
  headers.set("Accept", "application/json");
  const res = await fetch(BASE + path, { credentials: "same-origin", ...init, headers });
  if (!res.ok) throw new HttpError(res.status, `${init.method ?? "GET"} ${path}: ${res.status}`);
  if (res.status === 204) return undefined as T;
  return (await res.json()) as T;
}

export const api = {
  info: () => request<ChatInfo>("/info"),
  conversations: () => request<{ conversations: Conversation[] }>("/conversations").then((r) => r.conversations),
  createConversation: (title?: string) =>
    request<Conversation>("/conversations", { method: "POST", body: JSON.stringify(title ? { title } : {}) }),
  renameConversation: (id: string, title: string) =>
    request<Conversation>(`/conversations/${encodeURIComponent(id)}`, { method: "PATCH", body: JSON.stringify({ title }) }),
  deleteConversation: (id: string) => request<void>(`/conversations/${encodeURIComponent(id)}`, { method: "DELETE" }),
  messages: (id: string) =>
    request<{ messages: Message[] }>(`/conversations/${encodeURIComponent(id)}/messages`).then((r) => r.messages),
};

/**
 * Upload one file with progress. XMLHttpRequest because fetch() cannot report
 * upload progress. Resolves with the stored attachment.
 */
export function uploadFile(file: File, onProgress: (fraction: number) => void, signal: AbortSignal): Promise<Attachment> {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open("POST", `${BASE}/uploads?name=${encodeURIComponent(file.name)}`);
    xhr.setRequestHeader("Content-Type", file.type || "application/octet-stream");
    xhr.responseType = "json";
    xhr.upload.onprogress = (e) => e.lengthComputable && onProgress(e.loaded / e.total);
    xhr.onload = () => {
      if (xhr.status === 201 || xhr.status === 200) resolve(xhr.response as Attachment);
      else reject(new HttpError(xhr.status, `upload: ${xhr.status}`));
    };
    xhr.onerror = () => reject(new HttpError(0, "upload: network error"));
    xhr.onabort = () => reject(new DOMException("aborted", "AbortError"));
    signal.addEventListener("abort", () => xhr.abort(), { once: true });
    xhr.send(file);
  });
}

export interface StreamHandlers {
  user(message: Message): void;
  delta(text: string): void;
  done(message: Message): void;
}

/**
 * Send a message and read the reply as it is written. Resolves once `done`
 * arrives; rejects if the request fails or the stream ends early. Rejects with
 * `HttpError` (status set) only when the server refused the message, so the
 * caller knows it was never sent.
 */
export async function sendMessage(
  conversationId: string,
  body: { text: string; attachments: string[] },
  handlers: StreamHandlers,
  signal: AbortSignal,
): Promise<void> {
  const res = await fetch(`${BASE}/conversations/${encodeURIComponent(conversationId)}/messages`, {
    method: "POST",
    credentials: "same-origin",
    headers: { "Content-Type": "application/json", Accept: "text/event-stream" },
    body: JSON.stringify(body),
    signal,
  });
  if (!res.ok || !res.body) throw new HttpError(res.status, `send: ${res.status}`);
  let finished = false;
  await readEvents(res.body, (event, data) => {
    const parsed = JSON.parse(data);
    if (event === "user") handlers.user(parsed as Message);
    else if (event === "delta") handlers.delta((parsed as { text: string }).text);
    else if (event === "done") {
      finished = true;
      handlers.done(parsed as Message);
    }
  });
  if (!finished) throw new Error("stream ended before done");
}

/** Minimal server-sent events reader (the `event:` and `data:` fields). */
export async function readEvents(stream: ReadableStream<Uint8Array>, onEvent: (event: string, data: string) => void) {
  const reader = stream.getReader();
  const decoder = new TextDecoder();
  let buffer = "";
  let event = "message";
  let data: string[] = [];
  const line = (raw: string) => {
    if (raw === "") {
      if (data.length) onEvent(event, data.join("\n"));
      event = "message";
      data = [];
      return;
    }
    if (raw.startsWith(":")) return;
    const colon = raw.indexOf(":");
    const field = colon < 0 ? raw : raw.slice(0, colon);
    let value = colon < 0 ? "" : raw.slice(colon + 1);
    if (value.startsWith(" ")) value = value.slice(1);
    if (field === "event") event = value;
    else if (field === "data") data.push(value);
  };
  for (;;) {
    const { value, done } = await reader.read();
    if (done) break;
    buffer += decoder.decode(value, { stream: true });
    let index: number;
    while ((index = buffer.search(/\r\n|\r|\n/)) >= 0) {
      const sep = buffer[index] === "\r" && buffer[index + 1] === "\n" ? 2 : 1;
      // A lone "\r" at the end of the buffer may be the first half of "\r\n".
      if (buffer[index] === "\r" && sep === 1 && index === buffer.length - 1) break;
      line(buffer.slice(0, index));
      buffer = buffer.slice(index + sep);
    }
  }
  if (buffer) line(buffer);
  line("");
}
