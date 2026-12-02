// SPDX-License-Identifier: Apache-2.0
import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { csv, pdf, png } from "./fixtures";

// Screenshots for review; CHAT_SHOTS picks the folder.
const SHOTS = process.env.CHAT_SHOTS ?? "test-results/shots";
mkdirSync(SHOTS, { recursive: true });
// Let entrance transitions finish first.
const shot = async (page: Page, name: string) => {
  await page.waitForTimeout(450);
  await page.screenshot({ path: `${SHOTS}/${name}.png` });
};

const composer = (page: Page) => page.getByTestId("composer-input");

async function open(page: Page, query = "") {
  await page.goto(`/chat/${query}`);
  await expect(page.getByTestId("platform-name")).toContainText("OpenClaw");
}

async function sendText(page: Page, text: string) {
  await composer(page).fill(text);
  await composer(page).press("Enter");
}

async function waitForReply(page: Page) {
  const reply = page.locator('[data-role="assistant"]').last();
  await expect(reply.locator(".dz-streaming")).toHaveCount(0, { timeout: 20_000 });
  await expect(page.getByTestId("send")).toBeVisible();
  return reply;
}

test("loads the platform and conversations, most recent first", async ({ page }) => {
  await open(page);
  const items = page.getByTestId("conversation");
  await expect(items).toHaveCount(3);
  await expect(items.first()).toHaveText("Plan a weekend in Lisbon");
  await expect(items.last()).toHaveText("Rust borrow checker question");
  await expect(page.getByTestId("empty-thread")).toBeVisible();
  await expect(page.getByTestId("suggestion")).toHaveCount(4);
  await shot(page, "01-empty-light");

  await page.getByTestId("suggestion").nth(2).click();
  await expect(composer(page)).toHaveValue(/public-key encryption/);
  await expect(composer(page)).toBeFocused();

  await items.first().click();
  await expect(page).toHaveURL(/#\/c\//);
  await expect(page.locator('[data-role="assistant"]')).toContainText("Viva Viagem");
  await expect(page.getByTestId("conversation-title")).toHaveText("Plan a weekend in Lisbon");
  await expect(page).toHaveTitle("Plan a weekend in Lisbon · OpenClaw");
});

test("sends a message and renders the streamed reply", async ({ page }) => {
  // Everything is bundled: nothing is fetched from anywhere but the agent.
  const outside: string[] = [];
  page.on("request", (r) => !r.url().startsWith("http://localhost:4180/") && !r.url().startsWith("data:") && outside.push(r.url()));
  await open(page);
  await sendText(page, "Show me what you can render");
  // The question appears at once; the reply is written live.
  await expect(page.locator('[data-role="user"]')).toContainText("Show me what you can render");
  await expect(page.locator(".dz-streaming")).toBeVisible();
  await expect(page.getByTestId("stop")).toBeVisible();
  const reply = await waitForReply(page);

  await expect(reply.locator(".dz-code .hljs-keyword").first()).toBeVisible();
  await expect(reply.locator(".dz-code .dz-code-lang").first()).toHaveText("python");
  await expect(reply.locator(".dz-table table th").first()).toHaveText("Region");
  await expect(reply.locator(".katex").first()).toBeVisible();
  await expect(reply.locator(".dz-math-block .katex-display")).toBeVisible();
  await expect(reply.locator(".dz-diagram svg")).toBeVisible();
  await expect(reply.locator("input.dz-task:checked")).toHaveCount(1);
  const link = reply.locator('a[href="https://example.com/docs"]');
  await expect(link).toHaveAttribute("target", "_blank");
  await expect(link).toHaveAttribute("rel", "noopener noreferrer");
  // Remote images become links: reading a reply contacts no one else.
  await expect(reply.locator("img")).toHaveCount(0);
  await expect(reply.locator('a[href="https://example.com/tracker.png"]')).toHaveText("A remote picture");

  // The new conversation is titled by its first message.
  await expect(page.getByTestId("conversation").first()).toHaveText("Show me what you can render");
  await expect(page.locator('[aria-current="page"]')).toHaveText("Show me what you can render");

  await reply.locator(".dz-code").first().scrollIntoViewIfNeeded();
  await shot(page, "02-reply-light");
  await page.locator('[data-testid="messages"]').evaluate((el) => el.closest(".overflow-y-auto")!.scrollTo(0, 1e6));
  await shot(page, "03-reply-end-light");

  // Reloading shows the same conversation from the server.
  await page.reload();
  await expect(page.locator('[data-role="assistant"] .dz-diagram svg')).toBeVisible();
  expect(outside).toEqual([]);
});

test("uploads an image, a CSV and a PDF and opens each in its viewer", async ({ page }) => {
  await open(page);
  await page.getByTestId("file-input").setInputFiles([
    { name: "sunset.png", mimeType: "image/png", buffer: png() },
    { name: "cities.csv", mimeType: "text/csv", buffer: csv() },
    { name: "report.pdf", mimeType: "application/pdf", buffer: pdf() },
  ]);
  const chips = page.getByTestId("chip");
  await expect(chips).toHaveCount(3);
  await expect(chips.locator("img")).toHaveCount(1);
  await expect(page.locator('[data-testid="chip"][data-status="done"]')).toHaveCount(3);
  await composer(page).fill("Here are my files");
  await shot(page, "04-chips-light");
  await composer(page).press("Enter");
  await waitForReply(page);
  await expect(chips).toHaveCount(0);

  const user = page.locator('[data-role="user"]').last();
  await expect(user.getByTestId("attachment-image")).toHaveCount(1);
  await expect(user.getByTestId("attachment-file")).toHaveCount(2);
  await expect(page.locator('[data-role="assistant"]').last()).toContainText("cities.csv");

  // Image lightbox.
  await user.getByTestId("attachment-image").click();
  const viewer = page.getByTestId("viewer");
  await expect(viewer).toHaveAttribute("data-kind", "image");
  await expect(page.getByTestId("image-view")).toBeVisible();
  await expect(page.getByTestId("viewer-download")).toHaveAttribute("download", "sunset.png");
  await page.getByTestId("zoom-in").click();
  await page.keyboard.press("Escape");
  await expect(viewer).toHaveCount(0);

  // CSV table.
  await user.getByTestId("attachment-file").filter({ hasText: "cities.csv" }).click();
  await expect(viewer).toHaveAttribute("data-kind", "csv");
  const table = page.getByTestId("table-view");
  await expect(table.locator("th").nth(1)).toHaveText("city");
  await expect(table.locator("tbody tr")).toHaveCount(30);
  await expect(table).toContainText('Bridges, "port" wine');
  await shot(page, "05-viewer-csv-light");
  await page.getByTestId("viewer-close").click();

  // PDF with page navigation.
  await user.getByTestId("attachment-file").filter({ hasText: "report.pdf" }).click();
  await expect(viewer).toHaveAttribute("data-kind", "pdf");
  await expect(page.getByTestId("pdf-total")).toHaveText("/ 2");
  await expect(page.getByTestId("pdf-canvas")).toBeVisible();
  await page.getByTestId("pdf-next").click();
  await expect(page.getByTestId("pdf-page")).toHaveValue("2");
  await page.waitForTimeout(400);
  await shot(page, "06-viewer-pdf-light");
  await page.getByTestId("viewer-close").click();
});

test("opens spreadsheets, JSON, Markdown and HTML files", async ({ page }) => {
  await open(page);
  await page.getByTestId("conversation").filter({ hasText: "Quarterly revenue" }).click();
  const files = page.getByTestId("attachment-file");
  await expect(files).toHaveCount(4);
  await shot(page, "07-attachments-light");
  const viewer = page.getByTestId("viewer");

  await files.filter({ hasText: "revenue-2026.xlsx" }).click();
  await expect(viewer).toHaveAttribute("data-kind", "sheet");
  await expect(page.getByTestId("sheet-tab")).toHaveText(["Revenue", "Headcount"]);
  await expect(page.getByTestId("table-view")).toContainText("North");
  await page.getByTestId("sheet-tab").nth(1).click();
  await expect(page.getByTestId("table-view")).toContainText("Engineering");
  await shot(page, "08-viewer-xlsx-light");
  await page.getByTestId("viewer-close").click();

  await files.filter({ hasText: "summary.json" }).click();
  await expect(viewer).toHaveAttribute("data-kind", "json");
  const tree = page.getByTestId("json-view");
  await expect(tree).toContainText('"regions"');
  await expect(tree).toContainText("6341");
  await tree.getByTestId("json-toggle").nth(1).click();
  await expect(tree).not.toContainText("6341");
  await page.getByTestId("viewer-close").click();

  await files.filter({ hasText: "notes.md" }).click();
  await expect(page.getByTestId("markdown-view").locator("h1")).toHaveText("Notes");
  await expect(page.getByTestId("markdown-view").locator("table")).toBeVisible();
  await page.getByTestId("viewer-close").click();

  await files.filter({ hasText: "report.html" }).click();
  const frame = page.getByTestId("html-frame");
  await expect(frame).toHaveAttribute("sandbox", "");
  await expect(page.frameLocator('[data-testid="html-frame"]').locator("h1")).toHaveText("Revenue report");
  // Scripts don't run.
  await expect(page.frameLocator('[data-testid="html-frame"]').locator("body")).not.toContainText("SCRIPT RAN");
});

test("stops a streaming reply and reloads the conversation", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 560 });
  await open(page);
  await sendText(page, "Write slowly please");
  const reply = page.locator('[data-role="assistant"]').last();
  await expect(reply).toContainText("Paragraph 8", { timeout: 20_000 });

  // Scrolling up stops following the reply and offers a way back.
  await page.getByTestId("messages").hover();
  await page.mouse.wheel(0, -3000);
  await expect(page.getByTestId("jump")).toBeVisible();
  await page.getByTestId("jump").click();
  await expect(page.getByTestId("jump")).toBeHidden();

  await page.getByTestId("stop").click();
  await expect(page.getByTestId("stop")).toHaveCount(0);
  await expect(page.getByTestId("send")).toBeVisible();
  await expect(page.locator(".dz-streaming")).toHaveCount(0);
  // Reloaded from the server: the partial reply it kept, and the question once.
  await expect(reply).toContainText("Paragraph 1");
  await expect(page.locator('[data-role="user"]')).toHaveCount(1);
  await expect(composer(page)).toHaveValue("");
});

test("keyboard: Shift+Enter adds a line, Enter sends, controls are reachable", async ({ page }) => {
  await open(page);
  await composer(page).click();
  await composer(page).type("first line");
  await composer(page).press("Shift+Enter");
  await composer(page).type("second line");
  await expect(composer(page)).toHaveValue("first line\nsecond line");
  await expect(page.locator('[data-role="user"]')).toHaveCount(0);
  await composer(page).press("Enter");
  await expect(page.locator('[data-role="user"]')).toContainText("second line");
  await waitForReply(page);

  // Every control has a name, and Tab reaches the conversation list.
  const unnamed = await page.locator("button").evaluateAll((buttons) =>
    buttons
      .filter((b) => (b as HTMLElement).offsetParent !== null)
      .filter((b) => !(b.getAttribute("aria-label") || (b as HTMLElement).innerText.trim()))
      .map((b) => b.outerHTML.slice(0, 120)),
  );
  expect(unnamed).toEqual([]);
  await page.getByTestId("new-chat").focus();
  await page.keyboard.press("Tab");
  await expect(page.getByTestId("conversation").first()).toBeFocused();
});

test("a broken stream reloads instead of resending", async ({ page }) => {
  await open(page);
  let posts = 0;
  page.on("request", (r) => r.method() === "POST" && r.url().endsWith("/messages") && posts++);
  await sendText(page, "please break the connection");
  await expect(page.getByText("The reply was interrupted")).toBeVisible();
  await expect(page.locator('[data-role="user"]')).toHaveCount(1);
  await expect(page.locator(".dz-streaming")).toHaveCount(0);
  expect(posts).toBe(1);
});

test("an error reply can put the question back in the composer", async ({ page }) => {
  await open(page);
  await sendText(page, "This will fail");
  const error = page.locator('[data-role="error"]');
  await expect(error).toContainText("Your agent couldn’t answer");
  await expect(error).toContainText("rate limited");
  await expect(composer(page)).toHaveValue("");
  await page.getByTestId("retry").click();
  await expect(composer(page)).toHaveValue("This will fail");
  await shot(page, "09-error-light");
});

test("renames and deletes a conversation", async ({ page }) => {
  await open(page);
  const item = page.locator("li").filter({ has: page.getByTestId("conversation").filter({ hasText: "Rust borrow" }) });
  await item.hover();
  await item.getByTestId("conversation-menu").click();
  await page.getByRole("menuitem", { name: "Rename" }).click();
  const input = page.getByRole("textbox", { name: "Conversation name" });
  await input.fill("Ownership notes");
  await input.press("Enter");
  await expect(page.getByTestId("conversation").filter({ hasText: "Ownership notes" })).toHaveCount(1);
  await page.reload();
  await expect(page.getByTestId("conversation").filter({ hasText: "Ownership notes" })).toHaveCount(1);

  const renamed = page.locator("li").filter({ has: page.getByTestId("conversation").filter({ hasText: "Ownership notes" }) });
  await renamed.getByTestId("conversation").click();
  await renamed.getByTestId("conversation-menu").click();
  await page.getByRole("menuitem", { name: "Delete" }).click();
  await expect(page.getByRole("dialog")).toContainText("“Ownership notes”");
  await shot(page, "10-delete-confirm-light");
  await page.getByTestId("confirm-delete").click();
  await expect(page.getByTestId("conversation")).toHaveCount(2);
  await expect(page.getByTestId("empty-thread")).toBeVisible();
  await page.reload();
  await expect(page.getByTestId("conversation")).toHaveCount(2);
});

test("links to setup when the agent isn't ready", async ({ page }) => {
  await page.route("**/api/chat/info", (route) =>
    route.fulfill({
      json: {
        platform: { id: "hermes", name: "Hermes Agent" },
        ready: false,
        setup_url: "/setup",
        accepts: { images: true, files: true, max_upload_bytes: 1 },
        streaming: true,
      },
    }),
  );
  await page.goto("/chat/");
  await expect(page.getByTestId("not-ready")).toContainText("Hermes Agent isn’t set up yet");
  await expect(page.getByTestId("setup-link")).toHaveAttribute("href", "/setup");
  await expect(page.getByTestId("composer")).toHaveCount(0);
  await shot(page, "11-not-ready-light");
});

test("drops and pastes files onto the page", async ({ page }) => {
  await open(page);
  const drag = await page.evaluateHandle(() => {
    const data = new DataTransfer();
    data.items.add(new File(["a,b\n1,2\n"], "dropped.csv", { type: "text/csv" }));
    return data;
  });
  await page.dispatchEvent("main", "dragenter", { dataTransfer: drag });
  await expect(page.getByTestId("drop-overlay")).toBeVisible();
  await shot(page, "23-drop-light");
  await page.dispatchEvent("main", "drop", { dataTransfer: drag });
  await expect(page.getByTestId("drop-overlay")).toBeHidden();
  await expect(page.locator('[data-testid="chip"][data-status="done"]')).toHaveCount(1);

  // Pasting an image from the clipboard attaches it too.
  await composer(page).focus();
  await composer(page).evaluate((el) => {
    const data = new DataTransfer();
    data.items.add(new File([new Uint8Array([137, 80, 78, 71])], "pasted.png", { type: "image/png" }));
    el.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
  });
  await expect(page.getByTestId("chip")).toHaveCount(2);
  await page.getByTestId("remove-chip").first().click();
  await expect(page.getByTestId("chip")).toHaveCount(1);
});

test("explains when files can't be attached and enforces the size limit", async ({ page }) => {
  let accepts = { images: false, files: false, max_upload_bytes: 0 };
  await page.route("**/api/chat/info", (route) =>
    route.fulfill({ json: { platform: { id: "khoj", name: "Khoj" }, ready: true, setup_url: "/setup", accepts, streaming: true } }),
  );
  await page.goto("/chat/");
  const attach = page.getByTestId("attach");
  await expect(attach).toHaveAttribute("aria-disabled", "true");
  await expect(attach).toHaveAttribute("title", "This agent can’t receive files.");

  accepts = { images: true, files: false, max_upload_bytes: 50_000 };
  await page.reload();
  await expect(attach).toHaveAttribute("title", "Attach images");
  await expect(page.getByTestId("file-input")).toHaveAttribute("accept", "image/*");
  await page.getByTestId("file-input").setInputFiles([
    { name: "notes.csv", mimeType: "text/csv", buffer: csv() },
    { name: "huge.png", mimeType: "image/png", buffer: png(800, 600) },
  ]);
  await expect(page.getByText("notes.csv wasn’t added")).toBeVisible();
  await expect(page.getByText(/huge\.png is larger than 50/)).toBeVisible();
  await expect(page.getByTestId("chip")).toHaveCount(0);
});

test("Arabic is right to left", async ({ page }) => {
  await open(page, "?lang=ar");
  await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
  await expect(page.locator("html")).toHaveAttribute("lang", "ar");
  await expect(page.getByTestId("new-chat")).toHaveText("محادثة جديدة");
  const sidebar = await page.locator("#conversations").boundingBox();
  expect(sidebar!.x).toBeGreaterThan(600);
  await page.getByTestId("conversation").first().click();
  await expect(page.locator('[data-role="assistant"]')).toBeVisible();
  const bubble = await page.locator('[data-role="user"] > div').first().boundingBox();
  const main = await page.locator("main").boundingBox();
  // Mirrored: the reader's own bubbles sit on the left in RTL.
  expect(bubble!.x - main!.x).toBeLessThan(main!.width / 2);
  await shot(page, "12-arabic-rtl");
});

test("dark theme from the query string", async ({ page }) => {
  await open(page, "?theme=dark");
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  await shot(page, "13-empty-dark");
  await sendText(page, "Show me what you can render");
  const reply = await waitForReply(page);
  await expect(reply.locator(".dz-diagram svg")).toBeVisible();
  await reply.locator(".dz-code").first().scrollIntoViewIfNeeded();
  await shot(page, "14-reply-dark");
  await page.locator('[data-testid="messages"]').evaluate((el) => el.closest(".overflow-y-auto")!.scrollTo(0, 1e6));
  await shot(page, "15-reply-end-dark");
  await page.getByTestId("conversation").filter({ hasText: "Quarterly revenue" }).click();
  await page.getByTestId("attachment-file").filter({ hasText: "summary.json" }).click();
  await expect(page.getByTestId("json-view")).toBeVisible();
  await shot(page, "16-viewer-json-dark");
});

test("follows the system dark preference", async ({ browser }) => {
  const context = await browser.newContext({ colorScheme: "dark" });
  const page = await context.newPage();
  await open(page);
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  await context.close();
});

test.describe("phone", () => {
  test.use({ viewport: { width: 360, height: 740 }, hasTouch: true, isMobile: true, deviceScaleFactor: 2 });

  test("fits a 360px screen", async ({ page }) => {
    await open(page);
    await expect(page.locator("#conversations")).toHaveCount(0);
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    expect(overflow).toBeLessThanOrEqual(0);
    await shot(page, "17-mobile-empty");

    await page.getByTestId("show-sidebar").click();
    await expect(page.locator("#conversations")).toBeVisible();
    await shot(page, "18-mobile-drawer");
    await page.getByTestId("conversation").filter({ hasText: "Quarterly revenue" }).click();
    await expect(page.locator("#conversations")).toHaveCount(0);
    await expect(page.getByTestId("attachment-file")).toHaveCount(4);
    await shot(page, "19-mobile-files");

    await page.getByTestId("show-sidebar").click();
    await page.getByTestId("new-chat").click();
    await composer(page).fill("Show me what you can render");
    await page.getByTestId("send").click();
    const reply = await waitForReply(page);
    await expect(reply.locator(".dz-diagram svg")).toBeVisible();
    const wide = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    expect(wide).toBeLessThanOrEqual(0);
    await reply.locator(".dz-table").scrollIntoViewIfNeeded();
    await shot(page, "20-mobile-reply");

    await page.getByTestId("show-sidebar").click();
    await page.getByTestId("conversation").filter({ hasText: "Quarterly revenue" }).click();
    await page.getByTestId("attachment-file").filter({ hasText: "revenue-2026.xlsx" }).click();
    await expect(page.getByTestId("table-view")).toContainText("North");
    await shot(page, "21-mobile-viewer");
  });

  test("dark on a phone", async ({ page }) => {
    await open(page, "?theme=dark");
    await page.getByTestId("conversation").count();
    await page.getByTestId("show-sidebar").click();
    await page.getByTestId("conversation").filter({ hasText: "Rust borrow" }).click();
    await expect(page.locator(".dz-code .hljs-keyword").first()).toBeVisible();
    await shot(page, "22-mobile-dark");
  });
});

test("a prompt passed as ?draft= arrives typed in a new conversation, not sent", async ({ page }) => {
  await open(page, "?draft=" + encodeURIComponent("Plan my week\nwith three priorities"));
  await expect(composer(page)).toHaveValue("Plan my week\nwith three priorities");
  await expect(page).not.toHaveURL(/draft=/);
  await expect(page.locator('[data-role="user"]')).toHaveCount(0);
});
