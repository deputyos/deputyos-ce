// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { renderMarkdown, sanitize, type RenderEnv } from "../src/lib/markdown";

const env: RenderEnv = { streaming: false, dark: false, labels: { copy: "Copy", download: "Download", code: "text" } };
const render = (source: string) => {
  const box = document.createElement("div");
  box.innerHTML = renderMarkdown(source, env);
  return box;
};

describe("sanitize", () => {
  it("removes scripts, event handlers and javascript: links", () => {
    const out = sanitize('<p onclick="x()">hi</p><script>alert(1)</script><a href="javascript:alert(1)">x</a>');
    expect(out).not.toMatch(/script|onclick|javascript:/i);
    expect(out).toContain("hi");
  });

  it("forbids style and form elements", () => {
    const out = sanitize("<style>body{}</style><form><input></form><p>ok</p>");
    expect(out).not.toMatch(/<style|<form/);
    expect(out).toContain("<p>ok</p>");
  });

  it("opens links in a new tab without a referrer", () => {
    const box = document.createElement("div");
    box.innerHTML = sanitize('<a href="/somewhere">go</a>');
    const a = box.querySelector("a")!;
    expect(a.getAttribute("target")).toBe("_blank");
    expect(a.getAttribute("rel")).toBe("noopener noreferrer");
  });

  it("turns remote images into links so nothing is fetched", () => {
    const box = document.createElement("div");
    box.innerHTML = sanitize('<img src="https://example.com/t.png" alt="tracker">');
    expect(box.querySelector("img")).toBeNull();
    const a = box.querySelector("a")!;
    expect(a.getAttribute("href")).toBe("https://example.com/t.png");
    expect(a.textContent).toBe("tracker");
  });

  it("keeps same-origin and data: images", () => {
    const box = document.createElement("div");
    box.innerHTML = sanitize('<img src="/api/chat/files/abc" alt="a"><img src="data:image/png;base64,AAAA" alt="b">');
    expect(box.querySelectorAll("img")).toHaveLength(2);
  });
});

describe("renderMarkdown", () => {
  it("escapes raw HTML in the source", () => {
    const box = render("<img src=x onerror=alert(1)> **bold**");
    expect(box.querySelector("img")).toBeNull();
    expect(box.querySelector("strong")?.textContent).toBe("bold");
  });

  it("renders tables and task lists", () => {
    const box = render("| a | b |\n|---|---|\n| 1 | 2 |\n\n- [x] done\n- [ ] todo\n");
    expect(box.querySelector("table th")?.textContent).toBe("a");
    expect(box.querySelectorAll("input.dz-task")).toHaveLength(2);
    expect(box.querySelectorAll("input.dz-task[checked]")).toHaveLength(1);
  });

  it("wraps code in a block with copy and download buttons", () => {
    const box = render("```python\nprint('hi')\n```\n");
    const block = box.querySelector(".dz-code")!;
    expect(block.getAttribute("data-lang")).toBe("python");
    expect(block.querySelector('[data-action="copy"]')).not.toBeNull();
    expect(block.querySelector('[data-action="download"]')).not.toBeNull();
    expect(block.querySelector("code")?.textContent).toContain("print('hi')");
  });

  it("linkifies bare URLs as new-tab links", () => {
    const a = render("see https://example.com/docs").querySelector("a")!;
    expect(a.getAttribute("href")).toBe("https://example.com/docs");
    expect(a.getAttribute("target")).toBe("_blank");
  });
});
