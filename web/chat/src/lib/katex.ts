// SPDX-License-Identifier: Apache-2.0
// Math rendering, loaded on demand with its stylesheet and (woff2) fonts.
import katex from "katex";
import "katex/dist/katex.min.css";

export function renderMath(tex: string, display: boolean): string {
  return katex.renderToString(tex, { displayMode: display, throwOnError: false, strict: "ignore", output: "htmlAndMathml", maxSize: 50, maxExpand: 500 });
}
