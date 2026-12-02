// SPDX-License-Identifier: Apache-2.0
// The Markdown pipeline (markdown-it + DOMPurify) is its own chunk, fetched
// at startup in parallel with the first API calls, so the first paint doesn't
// wait for it. Until it arrives, messages show as plain text.
import { shallowRef } from "vue";

export type MarkdownModule = typeof import("./markdown");
export const markdown = shallowRef<MarkdownModule | null>(null);
let loading: Promise<MarkdownModule> | null = null;

export function loadMarkdown(): Promise<MarkdownModule> {
  loading ??= import("./markdown").then((m) => (markdown.value = m));
  return loading;
}
