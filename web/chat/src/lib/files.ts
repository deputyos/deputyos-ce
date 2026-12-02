// SPDX-License-Identifier: Apache-2.0
// Which viewer opens a file: by MIME type first, then by extension.
export type FileKind =
  | "image"
  | "pdf"
  | "csv"
  | "sheet"
  | "json"
  | "audio"
  | "video"
  | "markdown"
  | "html"
  | "code"
  | "text"
  | "other";

/** File extension → highlight.js language. */
export const CODE_EXTENSIONS: Record<string, string> = {
  js: "javascript", mjs: "javascript", cjs: "javascript", jsx: "javascript",
  ts: "typescript", tsx: "typescript", mts: "typescript",
  py: "python", rb: "ruby", rs: "rust", go: "go", java: "java", kt: "kotlin", kts: "kotlin",
  swift: "swift", c: "c", h: "c", cc: "cpp", cpp: "cpp", hpp: "cpp", cs: "csharp",
  php: "php", sh: "bash", bash: "bash", zsh: "bash", ps1: "powershell",
  sql: "sql", css: "css", scss: "scss", xml: "xml", svg: "xml", vue: "xml",
  yaml: "yaml", yml: "yaml", toml: "ini", ini: "ini", conf: "ini", cfg: "ini",
  dockerfile: "dockerfile", diff: "diff", patch: "diff", lua: "lua", r: "r",
};

const TEXT_EXTENSIONS = new Set(["txt", "log", "text", "env", "gitignore", "lock"]);
const IMAGE_EXTENSIONS = new Set(["png", "jpg", "jpeg", "gif", "webp", "avif", "bmp", "ico"]);
const AUDIO_EXTENSIONS = new Set(["mp3", "wav", "ogg", "oga", "m4a", "aac", "flac", "opus"]);
const VIDEO_EXTENSIONS = new Set(["mp4", "webm", "mov", "m4v", "ogv"]);
const SHEET_EXTENSIONS = new Set(["xlsx", "xls", "ods", "xlsm", "xlsb"]);

export function extension(name: string): string {
  const base = name.toLowerCase().split("/").pop() ?? "";
  if (base === "dockerfile") return "dockerfile";
  const dot = base.lastIndexOf(".");
  return dot >= 0 ? base.slice(dot + 1) : "";
}

export function fileKind(name: string, mime: string): FileKind {
  const ext = extension(name);
  const type = (mime || "").toLowerCase().split(";")[0].trim();
  if (type === "image/svg+xml" || ext === "svg") return "code";
  if (type.startsWith("image/") || IMAGE_EXTENSIONS.has(ext)) return "image";
  if (type === "application/pdf" || ext === "pdf") return "pdf";
  if (type === "text/csv" || type === "text/tab-separated-values" || ext === "csv" || ext === "tsv") return "csv";
  if (
    SHEET_EXTENSIONS.has(ext) ||
    type.includes("spreadsheetml") ||
    type === "application/vnd.ms-excel" ||
    type === "application/vnd.oasis.opendocument.spreadsheet"
  )
    return "sheet";
  if (type === "application/json" || ext === "json" || ext === "geojson") return "json";
  if (type.startsWith("audio/") || AUDIO_EXTENSIONS.has(ext)) return "audio";
  if (type.startsWith("video/") || VIDEO_EXTENSIONS.has(ext)) return "video";
  if (type === "text/markdown" || ext === "md" || ext === "markdown") return "markdown";
  if (type === "text/html" || ext === "html" || ext === "htm") return "html";
  if (CODE_EXTENSIONS[ext]) return "code";
  if (type.startsWith("text/") || TEXT_EXTENSIONS.has(ext)) return "text";
  return "other";
}

/** A short type label for a file card: "PDF", "XLSX", "PNG"… */
export function typeLabel(name: string, mime: string): string {
  const ext = extension(name);
  if (ext && ext.length <= 5) return ext.toUpperCase();
  const sub = (mime || "").split("/")[1]?.split(/[;+.-]/)[0];
  return (sub || "file").toUpperCase();
}
