// SPDX-License-Identifier: Apache-2.0
// A mock of the wizard chat API (served by ce-wizard under /api/chat)
// for `npm run dev` and the browser tests. It is a Vite plugin: the dev and
// preview servers gain `/api/chat/*` and redirect `/` to `/chat/`. It never
// reaches the production build.
//
// Every browser session gets its own state (a cookie, like the wizard's owner
// session), so parallel tests don't see each other's conversations.
//
// What the agent "answers" depends on the message:
//   contains "slow"  → a long reply streamed slowly (for the Stop button)
//   contains "fail"  → an `error` reply
//   contains "break" → the stream ends without `done` (a broken connection)
//   with attachments → a short description of what was received
//   anything else    → a tour of the renderers: code, a table, math, a diagram
import type { IncomingMessage, ServerResponse } from "node:http";
import { randomUUID } from "node:crypto";
import type { Plugin } from "vite";
import * as XLSX from "xlsx";

interface Conversation {
  id: string;
  title: string;
  created_at: string;
  updated_at: string;
  message_count: number;
}
interface Attachment {
  id: string;
  name: string;
  mime: string;
  size: number;
  url: string;
}
interface Message {
  id: string;
  role: "user" | "assistant" | "error";
  text: string;
  attachments: Attachment[];
  at: string;
}
interface StoredFile {
  name: string;
  mime: string;
  bytes: Buffer;
}
interface Session {
  conversations: Conversation[];
  messages: Map<string, Message[]>;
  renamed: Set<string>;
}

const MAX_UPLOAD = 10 * 1024 * 1024;
const sessions = new Map<string, Session>();
const files = new Map<string, StoredFile>();

const iso = (msAgo = 0) => new Date(Date.now() - msAgo).toISOString();
const HOUR = 3600_000;
const DAY = 24 * HOUR;

function storeFile(name: string, mime: string, bytes: Buffer): Attachment {
  const id = randomUUID().slice(0, 12);
  files.set(id, { name, mime, bytes });
  return { id, name, mime, size: bytes.length, url: `/api/chat/files/${id}` };
}

function sampleWorkbook(): Buffer {
  const wb = XLSX.utils.book_new();
  const revenue = [
    ["Region", "Q1", "Q2", "Q3", "Q4"],
    ["North", 1204, 1310, 1388, 1460],
    ["South", 980, 1022, 1105, 1190],
    ["East", 1530, 1498, 1602, 1711],
    ["West", 870, 935, 1010, 1102],
  ];
  const headcount = [
    ["Team", "People", "Open roles"],
    ["Engineering", 42, 5],
    ["Design", 9, 1],
    ["Sales", 23, 4],
  ];
  XLSX.utils.book_append_sheet(wb, XLSX.utils.aoa_to_sheet(revenue), "Revenue");
  XLSX.utils.book_append_sheet(wb, XLSX.utils.aoa_to_sheet(headcount), "Headcount");
  return XLSX.write(wb, { type: "buffer", bookType: "xlsx" }) as Buffer;
}

function seed(): Session {
  const s: Session = { conversations: [], messages: new Map(), renamed: new Set() };
  const add = (title: string, ago: number, messages: Omit<Message, "id">[]) => {
    const id = randomUUID().slice(0, 8);
    s.conversations.push({ id, title, created_at: iso(ago + HOUR), updated_at: iso(ago), message_count: messages.length });
    s.messages.set(
      id,
      messages.map((m) => ({ ...m, id: randomUUID().slice(0, 8) })),
    );
    s.renamed.add(id);
  };
  add("Plan a weekend in Lisbon", 2 * HOUR, [
    { role: "user", text: "Plan a relaxed weekend in Lisbon for two.", attachments: [], at: iso(2 * HOUR + 60_000) },
    {
      role: "assistant",
      text:
        "Here's an easy-going plan:\n\n**Saturday**\n1. Breakfast at a *pastelaria* in Alfama — try a *pastel de nata*.\n2. Ride tram 28 up to Graça for the view.\n3. Late lunch in Bairro Alto, sunset at the Miradouro de Santa Catarina.\n\n**Sunday**\n- Morning walk along the river to Belém.\n- The MAAT museum, then grilled sardines nearby.\n\n> Tip: buy a Viva Viagem card for trams and the metro.",
      attachments: [],
      at: iso(2 * HOUR),
    },
  ]);
  const workbook = storeFile("revenue-2026.xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", sampleWorkbook());
  const json = storeFile(
    "summary.json",
    "application/json",
    Buffer.from(JSON.stringify({ year: 2026, total: 21417, regions: { north: 5362, south: 4297, east: 6341, west: 3917 }, growth: [0.04, 0.06, 0.07], final: true, notes: null }, null, 2)),
  );
  const notes = storeFile("notes.md", "text/markdown", Buffer.from("# Notes\n\n- East grew fastest in **Q4**.\n- West is catching up.\n\n| Region | Share |\n|---|---:|\n| East | 30% |\n| North | 25% |\n"));
  const page = storeFile("report.html", "text/html", Buffer.from("<!doctype html><h1 style='font-family:sans-serif'>Revenue report</h1><p>Rendered without scripts.</p><script>document.body.innerHTML='SCRIPT RAN'</script>"));
  add("Quarterly revenue summary", 2 * DAY, [
    { role: "user", text: "Summarise this year's revenue by region.", attachments: [], at: iso(2 * DAY + 120_000) },
    {
      role: "assistant",
      text: "I put the numbers in a workbook and wrote a short summary. **East** leads with **$6,341k**; West grew the most in Q4 (+9%).",
      attachments: [workbook, json, notes, page],
      at: iso(2 * DAY),
    },
  ]);
  add("Rust borrow checker question", 9 * DAY, [
    { role: "user", text: "Why can't I borrow `v` mutably twice?", attachments: [], at: iso(9 * DAY + 60_000) },
    {
      role: "assistant",
      text: "Rust allows **either** one mutable reference **or** any number of shared ones at a time:\n\n```rust\nlet mut v = vec![1, 2, 3];\nlet a = &mut v;\nlet b = &mut v; // error[E0499]\na.push(4);\n```\n\nEnd the first borrow before taking the second.",
      attachments: [],
      at: iso(9 * DAY),
    },
  ]);
  return s;
}

const TOUR = [
  "Here's a quick tour of what this chat can show.",
  "",
  "## Code",
  "",
  "```python",
  "def fibonacci(n: int) -> list[int]:",
  '    """The first n Fibonacci numbers."""',
  "    a, b = 0, 1",
  "    out = []",
  "    for _ in range(n):",
  "        out.append(a)",
  "        a, b = b, a + b",
  "    return out",
  "```",
  "",
  "## A table",
  "",
  "| Region | Q3 | Q4 | Change |",
  "|:--|--:|--:|--:|",
  "| North | 1,388 | 1,460 | +5% |",
  "| East | 1,602 | 1,711 | +7% |",
  "| West | 1,010 | 1,102 | +9% |",
  "",
  "## Math",
  "",
  "Euler's identity $e^{i\\pi} + 1 = 0$ sits next to the Gaussian integral:",
  "",
  "$$\\int_{-\\infty}^{\\infty} e^{-x^2}\\,dx = \\sqrt{\\pi}$$",
  "",
  "## A diagram",
  "",
  "```mermaid",
  "flowchart LR",
  "  A[You] --> B(deputyOS)",
  "  B --> C{Agent}",
  "  C -->|tools| D[Workspace]",
  "  C -->|answer| A",
  "```",
  "",
  "- [x] Render code, tables, math and diagrams",
  "- [ ] Your turn — ask me anything",
  "",
  "Learn more at https://example.com/docs.",
  "",
  "![A remote picture](https://example.com/tracker.png)",
].join("\n");

const SLOW = Array.from({ length: 60 }, (_, i) => `Paragraph ${i + 1}: thinking carefully about the question and writing slowly.`).join("\n\n");

function session(req: IncomingMessage, res: ServerResponse): Session {
  const match = /(?:^|;\s*)dz_mock=([\w-]+)/.exec(req.headers.cookie ?? "");
  let id = match?.[1];
  if (!id || !sessions.has(id)) {
    id = id ?? randomUUID();
    sessions.set(id, seed());
    res.setHeader("Set-Cookie", `dz_mock=${id}; Path=/; HttpOnly; SameSite=Strict`);
  }
  return sessions.get(id)!;
}

function json(res: ServerResponse, status: number, body?: unknown) {
  res.statusCode = status;
  if (body === undefined) return res.end();
  res.setHeader("Content-Type", "application/json");
  res.end(JSON.stringify(body));
}

async function body(req: IncomingMessage, limit = Infinity): Promise<Buffer | null> {
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of req) {
    size += (chunk as Buffer).length;
    if (size > limit) return null;
    chunks.push(chunk as Buffer);
  }
  return Buffer.concat(chunks);
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

function chunksOf(text: string): string[] {
  const parts: string[] = [];
  for (let i = 0; i < text.length; ) {
    const n = 6 + Math.floor(Math.random() * 14);
    parts.push(text.slice(i, i + n));
    i += n;
  }
  return parts;
}

async function stream(req: IncomingMessage, res: ServerResponse, s: Session, conv: Conversation) {
  const raw = await body(req);
  const input = JSON.parse(raw!.toString() || "{}") as { text?: string; attachments?: string[] };
  const text = (input.text ?? "").trim();
  const attachments = (input.attachments ?? [])
    .map((id) => {
      const f = files.get(id);
      return f && { id, name: f.name, mime: f.mime, size: f.bytes.length, url: `/api/chat/files/${id}` };
    })
    .filter(Boolean) as Attachment[];
  if (!text && !attachments.length) return json(res, 400, { error: "empty message" });

  const list = s.messages.get(conv.id) ?? [];
  s.messages.set(conv.id, list);
  const user: Message = { id: randomUUID().slice(0, 8), role: "user", text, attachments, at: iso() };
  list.push(user);
  if (!s.renamed.has(conv.id) && !conv.title) conv.title = text.slice(0, 48) || attachments[0]?.name || "";
  conv.updated_at = iso();
  conv.message_count = list.length;

  res.statusCode = 200;
  res.setHeader("Content-Type", "text/event-stream");
  res.setHeader("Cache-Control", "no-cache");
  res.flushHeaders?.();
  const send = (event: string, data: unknown) => res.write(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`);
  send("user", user);

  let closed = false;
  res.on("close", () => (closed = true));

  const lower = text.toLowerCase();
  let reply: string;
  let role: Message["role"] = "assistant";
  let pace = 18;
  if (lower.includes("fail")) {
    role = "error";
    reply = "The agent could not answer: the AI service refused the request (rate limited).";
  } else if (lower.includes("slow")) {
    reply = SLOW;
    pace = 60;
  } else if (attachments.length) {
    reply = `I received ${attachments.length === 1 ? "one file" : `${attachments.length} files`}:\n\n${attachments
      .map((a) => `- \`${a.name}\` (${a.mime}, ${a.size} bytes)`)
      .join("\n")}\n\nThey're in my workspace under \`uploads/\`.`;
  } else {
    reply = TOUR;
  }

  let written = "";
  await sleep(250);
  if (role === "assistant") {
    for (const part of chunksOf(reply)) {
      if (closed) break;
      written += part;
      send("delta", { text: part });
      await sleep(pace);
      if (lower.includes("break") && written.length > 40) {
        res.destroy();
        return;
      }
    }
  } else written = reply;

  // Like the wizard, keep what was written even when the reader went away.
  const done: Message = { id: randomUUID().slice(0, 8), role, text: written, attachments: [], at: iso() };
  list.push(done);
  conv.updated_at = iso();
  conv.message_count = list.length;
  if (!closed) {
    send("done", done);
    res.end();
  }
}

async function handle(req: IncomingMessage, res: ServerResponse): Promise<boolean> {
  const url = new URL(req.url ?? "/", "http://mock");
  const path = url.pathname;
  if (!path.startsWith("/api/chat/")) return false;
  const s = session(req, res);
  const method = req.method ?? "GET";

  if (path === "/api/chat/info" && method === "GET") {
    return (
      json(res, 200, {
        platform: { id: "openclaw", name: "OpenClaw" },
        ready: true,
        setup_url: "/setup",
        accepts: { images: true, files: true, max_upload_bytes: MAX_UPLOAD },
        streaming: true,
      }),
      true
    );
  }
  if (path === "/api/chat/conversations") {
    if (method === "GET") {
      const sorted = [...s.conversations].sort((a, b) => b.updated_at.localeCompare(a.updated_at));
      return json(res, 200, { conversations: sorted }), true;
    }
    if (method === "POST") {
      const input = JSON.parse((await body(req))!.toString() || "{}") as { title?: string };
      const conv: Conversation = { id: randomUUID().slice(0, 8), title: input.title ?? "", created_at: iso(), updated_at: iso(), message_count: 0 };
      if (input.title) s.renamed.add(conv.id);
      s.conversations.push(conv);
      s.messages.set(conv.id, []);
      return json(res, 201, conv), true;
    }
  }
  const conv = /^\/api\/chat\/conversations\/([^/]+)(\/messages)?$/.exec(path);
  if (conv) {
    const found = s.conversations.find((c) => c.id === conv[1]);
    if (!found) return json(res, 404, { error: "not found" }), true;
    if (conv[2]) {
      if (method === "GET") return json(res, 200, { messages: s.messages.get(found.id) ?? [] }), true;
      if (method === "POST") return await stream(req, res, s, found), true;
    } else if (method === "PATCH") {
      const input = JSON.parse((await body(req))!.toString()) as { title: string };
      found.title = input.title;
      s.renamed.add(found.id);
      return json(res, 200, found), true;
    } else if (method === "DELETE") {
      s.conversations = s.conversations.filter((c) => c.id !== found.id);
      s.messages.delete(found.id);
      return json(res, 204), true;
    }
  }
  if (path === "/api/chat/uploads" && method === "POST") {
    const name = url.searchParams.get("name") || "file";
    const declared = Number(req.headers["content-length"] ?? 0);
    if (declared > MAX_UPLOAD) return json(res, 413, { error: "too large" }), true;
    const bytes = await body(req, MAX_UPLOAD);
    if (!bytes) return json(res, 413, { error: "too large" }), true;
    await sleep(150);
    return json(res, 201, storeFile(name, (req.headers["content-type"] as string) || "application/octet-stream", bytes)), true;
  }
  const file = /^\/api\/chat\/files\/([^/]+)$/.exec(path);
  if (file && method === "GET") {
    const f = files.get(file[1]);
    if (!f) return json(res, 404, { error: "not found" }), true;
    res.setHeader("Content-Type", f.mime);
    res.setHeader("Content-Disposition", `inline; filename="${encodeURIComponent(f.name)}"`);
    res.end(f.bytes);
    return true;
  }
  json(res, 404, { error: "not found" });
  return true;
}

type Next = (err?: unknown) => void;
function middleware(req: IncomingMessage, res: ServerResponse, next: Next) {
  const [pathname, query] = (req.url ?? "/").split("?");
  if (pathname === "/" || pathname === "/chat") {
    res.statusCode = 302;
    res.setHeader("Location", `/chat/${query ? `?${query}` : ""}`);
    return res.end();
  }
  handle(req, res).then(
    (handled) => !handled && next(),
    (err) => next(err),
  );
}

export function mockChatApi(): Plugin {
  return {
    name: "deputyos-mock-chat-api",
    configureServer(server) {
      server.middlewares.use(middleware);
    },
    configurePreviewServer(server) {
      server.middlewares.use(middleware);
    },
  };
}
