// SPDX-License-Identifier: Apache-2.0
import preset from "@deputyos-ce/ui/tailwind-preset";

/** @type {import('tailwindcss').Config} */
export default {
  presets: [preset],
  content: ["./index.html", "./src/**/*.{vue,ts}", "../ui/src/**/*.{vue,ts}"],
};
