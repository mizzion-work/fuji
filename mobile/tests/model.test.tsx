import { expect, test } from "nsh/test";
import { ago, cleanRelay, commentTarget, diffRows, inbox, plural } from "../src/model";
import { overview } from "./fake";

test("inbox: needs-you across repos, the rest by state", () => {
  const box = inbox(overview);
  expect(box.total).toBe(3);
  expect(box.needsYou.map((e) => e.item.key)).toEqual(["agent/ask", "agent/review"]);
  expect(box.repos[0].entries.map((e) => e.item.key)).toEqual(["agent/working"]);
  expect(inbox(null).total).toBe(0);
});

test("diff rows and where a comment on them goes", () => {
  const rows = diffRows({
    path: "a.rs",
    change: "modified",
    binary: false,
    additions: 1,
    deletions: 1,
    omitted: false,
    hunks: [
      {
        header: "@@ -1,2 +1,2 @@",
        lines: [
          { k: " ", o: 1, n: 1, t: "fn main() {" },
          { k: "-", o: 2, t: "  old();" },
          { k: "+", n: 2, t: "  new();" },
        ],
      },
    ],
  });
  expect(rows.map((r) => r.kind)).toEqual(["hunk", "line", "line", "line"]);
  expect(commentTarget(rows[0])).toBe(null);
  expect(commentTarget(rows[1])).toEqual({ side: "new", line: 1 });
  expect(commentTarget(rows[2])).toEqual({ side: "old", line: 2 });
  expect(commentTarget(rows[3])).toEqual({ side: "new", line: 2 });
});

test("wording helpers", () => {
  expect(plural(1, "file")).toBe("1 file");
  expect(plural(3, "file")).toBe("3 files");
  expect(ago(1000, 1030)).toBe("just now");
  expect(ago(1000, 1000 + 7200)).toBe("2 h ago");
  expect(cleanRelay(" https://relay.example.dev/ ")).toBe("https://relay.example.dev");
  expect(cleanRelay("http://relay.example.dev")).toBe(null);
  expect(cleanRelay("not a url")).toBe(null);
});
