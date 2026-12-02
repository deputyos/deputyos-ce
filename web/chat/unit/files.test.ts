// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from "vitest";
import { extension, fileKind, typeLabel } from "../src/lib/files";

describe("extension", () => {
  it("lower-cases and takes the last dot", () => {
    expect(extension("Report.Final.PDF")).toBe("pdf");
    expect(extension("archive.tar.gz")).toBe("gz");
  });
  it("is empty without a dot and knows Dockerfile", () => {
    expect(extension("README")).toBe("");
    expect(extension("path/to/Dockerfile")).toBe("dockerfile");
  });
});

describe("fileKind", () => {
  it.each([
    ["photo.jpg", "", "image"],
    ["x.bin", "image/png", "image"],
    ["doc.pdf", "", "pdf"],
    ["data.csv", "", "csv"],
    ["data.tsv", "", "csv"],
    ["book.xlsx", "", "sheet"],
    ["x", "application/vnd.oasis.opendocument.spreadsheet", "sheet"],
    ["config.json", "", "json"],
    ["note.m4a", "", "audio"],
    ["clip.webm", "video/webm", "video"],
    ["README.md", "", "markdown"],
    ["page.html", "", "html"],
    ["main.rs", "", "code"],
    ["server.log", "", "text"],
    ["blob.bin", "application/octet-stream", "other"],
  ])("%s (%s) is %s", (name, mime, kind) => {
    expect(fileKind(name, mime)).toBe(kind);
  });

  it("never treats SVG as an image (it could carry script)", () => {
    expect(fileKind("logo.svg", "image/svg+xml")).toBe("code");
  });

  it("ignores MIME parameters and case", () => {
    expect(fileKind("x", "Text/CSV; charset=utf-8")).toBe("csv");
  });
});

describe("typeLabel", () => {
  it("uses a short extension", () => {
    expect(typeLabel("sheet.xlsx", "")).toBe("XLSX");
  });
  it("falls back to the MIME subtype, then FILE", () => {
    expect(typeLabel("noext", "application/pdf")).toBe("PDF");
    expect(typeLabel("noext", "")).toBe("FILE");
  });
});
