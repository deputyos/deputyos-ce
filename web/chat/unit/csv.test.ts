// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from "vitest";
import { parseDelimited } from "../src/lib/csv";

describe("parseDelimited", () => {
  it("splits plain comma-separated rows", () => {
    expect(parseDelimited("a,b,c\n1,2,3\n")).toEqual([
      ["a", "b", "c"],
      ["1", "2", "3"],
    ]);
  });

  it("handles quoted fields, doubled quotes and newlines inside quotes", () => {
    const text = 'name,note\n"Smith, Jo","said ""hi""\nthen left"\n';
    expect(parseDelimited(text)).toEqual([
      ["name", "note"],
      ["Smith, Jo", 'said "hi"\nthen left'],
    ]);
  });

  it("accepts CRLF line endings and a trailing row without a newline", () => {
    expect(parseDelimited("x,y\r\n1,2\r\n3,4")).toEqual([
      ["x", "y"],
      ["1", "2"],
      ["3", "4"],
    ]);
  });

  it("drops a byte-order mark", () => {
    expect(parseDelimited("\uFEFFa,b\n1,2")[0]).toEqual(["a", "b"]);
  });

  it("guesses the delimiter from the first line", () => {
    expect(parseDelimited("a;b;c\n1;2;3")).toEqual([
      ["a", "b", "c"],
      ["1", "2", "3"],
    ]);
    expect(parseDelimited("a\tb\n1\t2")).toEqual([
      ["a", "b"],
      ["1", "2"],
    ]);
  });

  it("uses an explicit delimiter when given", () => {
    expect(parseDelimited("a;b,c", ",")).toEqual([["a;b", "c"]]);
  });

  it("keeps empty fields", () => {
    expect(parseDelimited("a,,c\n,,")).toEqual([
      ["a", "", "c"],
      ["", "", ""],
    ]);
  });

  it("stops shortly after maxRows", () => {
    const text = Array.from({ length: 50 }, (_, i) => `${i},x`).join("\n");
    const rows = parseDelimited(text, ",", 10);
    expect(rows.length).toBeLessThanOrEqual(11);
    expect(rows[0]).toEqual(["0", "x"]);
  });
});
