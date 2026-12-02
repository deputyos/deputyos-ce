// SPDX-License-Identifier: Apache-2.0
import { ref, watchEffect } from "vue";

export type ThemeMode = "system" | "light" | "dark";
const KEY = "deputyos-theme";

function stored(): ThemeMode {
  try {
    const value = localStorage.getItem(KEY);
    return value === "light" || value === "dark" ? value : "system";
  } catch {
    return "system";
  }
}

const mode = ref<ThemeMode>(stored());
const media = typeof window !== "undefined" ? window.matchMedia("(prefers-color-scheme: dark)") : null;
const systemDark = ref(media?.matches ?? false);
media?.addEventListener("change", (event) => (systemDark.value = event.matches));

/** Follows the operating system unless the user picks light or dark. */
export function useTheme() {
  watchEffect(() => {
    const resolved = mode.value === "system" ? (systemDark.value ? "dark" : "light") : mode.value;
    document.documentElement.dataset.theme = resolved;
    try {
      if (mode.value === "system") localStorage.removeItem(KEY);
      else localStorage.setItem(KEY, mode.value);
    } catch {
      /* storage can be unavailable; the choice then lasts for this session */
    }
  });
  return { mode };
}
