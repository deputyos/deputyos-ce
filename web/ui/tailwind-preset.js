// SPDX-License-Identifier: Apache-2.0
/**
 * Tailwind 3 preset for deputyOS. Semantic colours resolve to the CSS
 * variables in src/tokens.css, so light and dark themes need no `dark:`
 * variants. The numbered `accent` scale is kept for older class names.
 * Consumers add this package's `src/**\/*.vue` to their Tailwind `content`.
 */
const token = (name) => `rgb(var(--dz-${name}) / <alpha-value>)`;

/** @type {import('tailwindcss').Config} */
export default {
  darkMode: ["selector", '[data-theme="dark"]'],
  theme: {
    extend: {
      fontFamily: {
        sans: ['"Inter Variable"', '"Inter"', "ui-sans-serif", "system-ui", "sans-serif"],
        display: ['"Bricolage Grotesque Variable"', '"Inter Variable"', "ui-sans-serif", "system-ui", "sans-serif"],
        mono: ['"JetBrains Mono Variable"', '"JetBrains Mono"', "ui-monospace", "monospace"],
      },
      colors: {
        bg: token("bg"),
        surface: { DEFAULT: token("surface"), 2: token("surface-2"), 3: token("surface-3") },
        line: { DEFAULT: token("border"), strong: token("border-strong") },
        fg: { DEFAULT: token("fg"), muted: token("fg-muted"), subtle: token("fg-subtle") },
        accent: {
          DEFAULT: token("accent"),
          hover: token("accent-hover"),
          soft: token("accent-soft"),
          fg: token("accent-fg"),
          // Signal orange.
          50: "#fff4ed",
          100: "#ffe8db",
          200: "#ffcdb3",
          300: "#ffa780",
          400: "#ff7a45",
          500: "#ff5a1f",
          600: "#e04612",
          700: "#bd3c0a",
          800: "#94300b",
          900: "#6e250c",
        },
        signal: token("signal"),
        ink: token("ink"),
        paper: token("paper"),
        success: { DEFAULT: token("success"), soft: token("success-soft") },
        warning: { DEFAULT: token("warning"), soft: token("warning-soft") },
        danger: { DEFAULT: token("danger"), soft: token("danger-soft") },
        info: { DEFAULT: token("info"), soft: token("info-soft") },
        chart: { 1: token("chart-1"), 2: token("chart-2") },
        overlay: token("overlay"),
      },
      borderRadius: { dz: "var(--dz-radius)" },
      boxShadow: { dz: "var(--dz-shadow)", "dz-lg": "var(--dz-shadow-lg)" },
      keyframes: {
        "dz-in": { from: { opacity: "0", transform: "translateY(4px) scale(0.98)" }, to: { opacity: "1", transform: "none" } },
        "dz-pulse": { "0%,100%": { opacity: "1" }, "50%": { opacity: "0.35" } },
        "dz-indeterminate": { from: { transform: "translateX(-100%)" }, to: { transform: "translateX(300%)" } },
      },
      animation: {
        "dz-in": "dz-in 160ms cubic-bezier(0.2, 0.8, 0.2, 1)",
        "dz-pulse": "dz-pulse 1.6s ease-in-out infinite",
        "dz-indeterminate": "dz-indeterminate 1.4s ease-in-out infinite",
      },
    },
  },
};
