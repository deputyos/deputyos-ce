// SPDX-License-Identifier: Apache-2.0
// Diagrams for ```mermaid fences, loaded on demand. "strict" security: no
// click handlers, no HTML in labels; the SVG is sanitised again by the caller.
import mermaid from "mermaid";

let counter = 0;
let configured: boolean | null = null;

const FONT = '"Inter Variable", "Inter", ui-sans-serif, system-ui, sans-serif';

function configure(dark: boolean) {
  if (configured === dark) return;
  configured = dark;
  mermaid.initialize({
    startOnLoad: false,
    securityLevel: "strict",
    htmlLabels: false,
    flowchart: { htmlLabels: false, curve: "basis" },
    fontFamily: FONT,
    theme: "base",
    themeVariables: dark
      ? {
          darkMode: true,
          background: "#101624",
          fontFamily: FONT,
          primaryColor: "#1e283e",
          primaryTextColor: "#f3efe8",
          primaryBorderColor: "#ff7034",
          secondaryColor: "#161e30",
          tertiaryColor: "#101624",
          lineColor: "#aab0c0",
          textColor: "#f3efe8",
          noteBkgColor: "#3e1e12",
          edgeLabelBackground: "#101624",
          clusterBkg: "#161e30",
          clusterBorder: "#33405c",
          noteTextColor: "#f3efe8",
        }
      : {
          darkMode: false,
          background: "#fffdf9",
          fontFamily: FONT,
          primaryColor: "#fff4ed",
          primaryTextColor: "#0f1626",
          primaryBorderColor: "#bd3c0a",
          secondaryColor: "#f1ede5",
          tertiaryColor: "#fffdf9",
          lineColor: "#485063",
          textColor: "#0f1626",
          noteBkgColor: "#ffe8db",
          edgeLabelBackground: "#fffdf9",
          clusterBkg: "#f7f4ee",
          clusterBorder: "#ccc4b6",
          noteTextColor: "#0f1626",
        },
  });
}

export async function renderDiagram(code: string, dark: boolean): Promise<string> {
  configure(dark);
  await mermaid.parse(code);
  const id = `dz-mermaid-${++counter}`;
  try {
    const { svg } = await mermaid.render(id, code);
    return svg;
  } finally {
    document.getElementById(id)?.remove();
    document.getElementById(`d${id}`)?.remove();
  }
}
