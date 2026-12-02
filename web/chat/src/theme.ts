// SPDX-License-Identifier: Apache-2.0
// Light or dark: ?theme=light|dark, else the system's colour scheme (followed
// live). Sets data-theme on <html>; the @deputyos-ce/ui tokens do the rest.
import { ref } from "vue";

const asked = new URLSearchParams(location.search).get("theme");
const media = window.matchMedia("(prefers-color-scheme: dark)");

export const isDark = ref(asked === "dark" || (asked !== "light" && media.matches));

function apply() {
  document.documentElement.dataset.theme = isDark.value ? "dark" : "light";
}

export function initTheme() {
  apply();
  if (asked !== "light" && asked !== "dark") {
    media.addEventListener("change", (event) => {
      isDark.value = event.matches;
      apply();
    });
  }
}
