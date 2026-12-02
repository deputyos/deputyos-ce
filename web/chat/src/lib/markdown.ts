// SPDX-License-Identifier: Apache-2.0
// Markdown → sanitised HTML for messages and Markdown files.
//
// markdown-it parses (tables, linkify, typographer, task lists, $math$). The
// heavy renderers load on demand the first time something needs them:
// highlight.js for code, KaTeX for math, Mermaid for diagrams. Until then the
// output is plain (escaped code, raw TeX); when a renderer arrives,
// `renderVersion` changes and every message renders again.
//
// All HTML goes through DOMPurify (a private instance, so its hooks don't
// touch the copy Mermaid uses). Links open in a new tab without a referrer.
// Images load only from the agent itself (or data: URLs): a remote image in a
// reply becomes a link, so reading a reply never contacts a third party.
import MarkdownIt, { type StateBlock, type StateCore, type StateInline } from "markdown-it";
import createDOMPurify from "dompurify";
import { ref } from "vue";

/** Bumped whenever a renderer finishes loading or a diagram is drawn. */
export const renderVersion = ref(0);

type Highlighter = typeof import("./highlight");
type MathRenderer = typeof import("./katex");

let highlighter: Highlighter | null = null;
let highlighterLoading: Promise<void> | null = null;
let math: MathRenderer | null = null;
let mathLoading: Promise<void> | null = null;

export function loadHighlighter(): Promise<void> {
  highlighterLoading ??= import("./highlight").then((m) => {
    highlighter = m;
    renderVersion.value++;
  });
  return highlighterLoading;
}

function loadMath() {
  mathLoading ??= import("./katex").then((m) => {
    math = m;
    renderVersion.value++;
  });
}

export function highlightCode(code: string, language: string): string | null {
  if (!highlighter) {
    void loadHighlighter();
    return null;
  }
  return highlighter.highlight(code, language);
}

// --- Mermaid -----------------------------------------------------------------

interface Diagram {
  svg?: string;
  failed?: boolean;
  pending?: boolean;
}
const diagrams = new Map<string, Diagram>();

function diagramKey(code: string, dark: boolean) {
  return `${dark ? "d" : "l"}:${code}`;
}

function drawDiagram(code: string, dark: boolean) {
  const key = diagramKey(code, dark);
  if (diagrams.has(key)) return;
  diagrams.set(key, { pending: true });
  import("./mermaid")
    .then((m) => m.renderDiagram(code, dark))
    .then((svg) => {
      const clean = purify.sanitize(svg, { USE_PROFILES: { svg: true, svgFilters: true }, ADD_TAGS: ["style"] });
      diagrams.set(key, { svg: clean });
    })
    .catch(() => diagrams.set(key, { failed: true }))
    .finally(() => renderVersion.value++);
}

// --- Sanitiser -------------------------------------------------------------

const purify = createDOMPurify(window);
function remote(src: string): boolean {
  if (src.startsWith("data:image/")) return false;
  try {
    return new URL(src, location.href).origin !== location.origin;
  } catch {
    return true;
  }
}
purify.addHook("afterSanitizeAttributes", (node) => {
  if (node.tagName === "A" && node.hasAttribute("href")) {
    node.setAttribute("target", "_blank");
    node.setAttribute("rel", "noopener noreferrer");
  }
  if (node.tagName === "IMG") {
    const src = node.getAttribute("src") ?? "";
    if (remote(src)) {
      const link = node.ownerDocument.createElement("a");
      link.setAttribute("href", src);
      link.setAttribute("target", "_blank");
      link.setAttribute("rel", "noopener noreferrer");
      link.textContent = node.getAttribute("alt") || src;
      node.replaceWith(link);
    }
  }
});

export function sanitize(html: string): string {
  return purify.sanitize(html, { ADD_ATTR: ["target"], FORBID_TAGS: ["style", "form"], FORBID_ATTR: ["srcset"] });
}

// --- markdown-it -------------------------------------------------------------

const md = new MarkdownIt({ html: false, linkify: true, typographer: true, breaks: false });
md.linkify.set({ fuzzyEmail: false });
const escape = md.utils.escapeHtml;

export interface RenderEnv {
  streaming: boolean;
  dark: boolean;
  labels: { copy: string; download: string; code: string };
  /** Slots for diagram SVGs, filled in after sanitising. */
  slots?: string[];
}

const ICON_COPY =
  '<svg aria-hidden="true" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="8" y="8" width="14" height="14" rx="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/></svg>';
const ICON_DOWNLOAD =
  '<svg aria-hidden="true" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 15V3"/><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><path d="m7 10 5 5 5-5"/></svg>';

function codeBlock(code: string, language: string, env: RenderEnv): string {
  const highlighted = highlightCode(code, language);
  const label = language || env.labels.code;
  return (
    `<div class="dz-code" data-lang="${escape(language)}">` +
    `<div class="dz-code-bar"><span class="dz-code-lang">${escape(label)}</span><span class="dz-code-actions">` +
    `<button type="button" class="dz-code-btn" data-action="copy" aria-label="${escape(env.labels.copy)}" title="${escape(env.labels.copy)}">${ICON_COPY}<span>${escape(env.labels.copy)}</span></button>` +
    `<button type="button" class="dz-code-btn" data-action="download" aria-label="${escape(env.labels.download)}" title="${escape(env.labels.download)}">${ICON_DOWNLOAD}</button>` +
    `</span></div>` +
    `<pre><code class="hljs${language ? ` language-${escape(language)}` : ""}">${highlighted ?? escape(code)}</code></pre></div>`
  );
}

md.renderer.rules.fence = (tokens, idx, _options, renderEnv) => {
  const env = renderEnv as unknown as RenderEnv;
  const token = tokens[idx];
  const language = token.info.trim().split(/\s+/)[0].toLowerCase();
  const code = token.content.replace(/\n$/, "");
  if (language === "mermaid" && !env.streaming) {
    const diagram = diagrams.get(diagramKey(code, env.dark));
    if (diagram?.svg) {
      env.slots ??= [];
      env.slots.push(diagram.svg);
      return `<figure class="dz-diagram" data-slot="${env.slots.length - 1}"></figure>`;
    }
    if (!diagram) drawDiagram(code, env.dark);
    if (!diagram?.failed) return `<div class="dz-diagram-pending">${codeBlock(code, language, env)}</div>`;
  }
  return codeBlock(code, language, env);
};
md.renderer.rules.code_block = (tokens, idx, _options, env) => codeBlock(tokens[idx].content.replace(/\n$/, ""), "", env as unknown as RenderEnv);

md.renderer.rules.table_open = () => '<div class="dz-table"><table>';
md.renderer.rules.table_close = () => "</table></div>";

// Math: $…$, $$…$$, \(…\) and \[…\] inline; $$ or \[ blocks on their own lines.
function mathInline(state: StateInline, silent: boolean): boolean {
  const src = state.src;
  const start = state.pos;
  let open: string;
  let close: string;
  let display: boolean;
  if (src.startsWith("$$", start)) [open, close, display] = ["$$", "$$", true];
  else if (src[start] === "$") [open, close, display] = ["$", "$", false];
  else if (src.startsWith("\\(", start)) [open, close, display] = ["\\(", "\\)", false];
  else if (src.startsWith("\\[", start)) [open, close, display] = ["\\[", "\\]", true];
  else return false;

  const from = start + open.length;
  if (open === "$") {
    // "$5 and $10" is money, not math: no space after the opening $.
    if (from >= state.posMax || /\s/.test(src[from])) return false;
  }
  let end = from;
  for (;;) {
    end = src.indexOf(close, end);
    if (end < 0) return false;
    if (src[end - 1] === "\\" && open === "$") {
      end += 1;
      continue;
    }
    break;
  }
  if (end === from) return false;
  if (open === "$") {
    if (/\s/.test(src[end - 1])) return false;
    if (/\d/.test(src[end + 1] ?? "")) return false;
  }
  if (!silent) {
    const token = state.push("math", "", 0);
    token.content = src.slice(from, end);
    token.meta = { display };
  }
  state.pos = end + close.length;
  return true;
}

function mathBlock(state: StateBlock, startLine: number, endLine: number, silent: boolean): boolean {
  const lineText = (line: number) => state.src.slice(state.bMarks[line] + state.tShift[line], state.eMarks[line]);
  const first = lineText(startLine);
  const open = first.startsWith("$$") ? "$$" : first.startsWith("\\[") ? "\\[" : null;
  if (!open) return false;
  const close = open === "$$" ? "$$" : "\\]";
  let body = first.slice(2);
  let line = startLine;
  let found = false;
  if (body.trimEnd().endsWith(close)) {
    body = body.trimEnd().slice(0, -2);
    found = true;
  } else {
    const parts = [body];
    while (++line < endLine) {
      const text = lineText(line);
      if (text.trimEnd().endsWith(close)) {
        parts.push(text.trimEnd().slice(0, -2));
        found = true;
        break;
      }
      parts.push(text);
    }
    body = parts.join("\n");
  }
  if (!found) return false;
  if (silent) return true;
  const token = state.push("math", "", 0);
  token.block = true;
  token.content = body.trim();
  token.meta = { display: true };
  token.map = [startLine, line + 1];
  state.line = line + 1;
  return true;
}

md.inline.ruler.before("escape", "math", mathInline);
md.block.ruler.before("fence", "math", mathBlock, { alt: ["paragraph", "reference", "blockquote", "list"] });
md.renderer.rules.math = (tokens, idx) => {
  const { content, meta, block } = tokens[idx];
  const display = !!meta?.display;
  let html: string;
  if (math) {
    html = math.renderMath(content, display);
  } else {
    loadMath();
    html = `<code class="dz-math-raw">${escape(content)}</code>`;
  }
  if (block) return `<div class="dz-math-block">${html}</div>`;
  return display ? `<span class="dz-math-display">${html}</span>` : html;
};

// Task lists: "- [ ] item" and "- [x] item".
md.core.ruler.after("inline", "task_lists", (state: StateCore) => {
  const tokens = state.tokens;
  for (let i = 2; i < tokens.length; i++) {
    const inline = tokens[i];
    if (inline.type !== "inline" || tokens[i - 1].type !== "paragraph_open" || tokens[i - 2].type !== "list_item_open") continue;
    const match = /^\[([ xX])\][  ]/.exec(inline.content);
    const first = inline.children?.[0];
    if (!match || !first || first.type !== "text" || !first.content.startsWith(match[0])) continue;
    first.content = first.content.slice(match[0].length);
    const box = new state.Token("html_inline", "", 0);
    box.content = `<input type="checkbox" class="dz-task" disabled${match[1] === " " ? "" : " checked"}> `;
    inline.children!.unshift(box);
    tokens[i - 2].attrJoin("class", "dz-task-item");
  }
});

/** Render Markdown to sanitised HTML. */
export function renderMarkdown(source: string, env: RenderEnv): string {
  const local: RenderEnv = { ...env, slots: [] };
  let html = sanitize(md.render(source, local as unknown as Record<string, unknown>));
  if (local.slots!.length) {
    html = html.replace(/<figure class="dz-diagram" data-slot="(\d+)"><\/figure>/g, (_, n) => `<figure class="dz-diagram">${local.slots![Number(n)]}</figure>`);
  }
  return html;
}
