// SPDX-License-Identifier: Apache-2.0
import { createApp } from "vue";
import App from "./App.vue";
import { i18n, preferredLocale, setLocale } from "./i18n";
import { initTheme } from "./theme";
import { boot } from "./store";
import { loadMarkdown } from "./lib/renderer";
import "./style.css";

initTheme();
void loadMarkdown();
// Load the language before the first paint so text doesn't switch under the reader.
void setLocale(preferredLocale()).finally(() => {
  createApp(App).use(i18n).mount("#app");
  void boot();
});
