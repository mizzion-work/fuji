// One file's diff: hunks with both line numbers. Tap a line to comment.
// Added and removed lines are marked by their sign ("+", "−") and a blue or
// orange tint, never by red and green.
import { List, Text, View } from "nsh";
import { Button } from "nsh/base";
import { fuji } from "../link";
import { loader } from "../load";
import { type DiffRow, commentTarget, commentsOn, diffRows, lineKind } from "../model";
import { nav } from "../nav";
import type { CommentView } from "../proto";
import { Muted, Page, Problem } from "../ui";

export function FileDiffPage(props: { repo: string; itemKey: string; path: string }) {
  const diff = loader(props.repo, () => fuji.diff(props.repo, props.itemKey, props.path));
  const item = loader(props.repo, () => fuji.item(props.repo, props.itemKey));
  const file = () => diff.data()?.files.find((f) => f.path === props.path) ?? diff.data()?.files[0] ?? null;
  const rows = () => {
    const f = file();
    return f ? diffRows(f) : [];
  };
  const comments = (): CommentView[] => item.data()?.comments ?? [];
  const count = (row: DiffRow) => {
    const t = commentTarget(row);
    return t ? commentsOn(comments(), props.path, t.side, t.line).length : 0;
  };
  const open = (row: DiffRow) => {
    const t = commentTarget(row);
    const head = diff.data()?.head;
    if (!t || !head || row.kind !== "line") return;
    nav.push({ name: "line", repo: props.repo, key: props.itemKey, path: props.path, side: t.side, line: t.line, code: row.t, head });
  };
  const name = () => props.path.split("/").pop() ?? props.path;

  return (
    <Page title={name()}>
      <View class="flex-1">
        <View class="gap-1 border-b border-border px-4 py-2">
          <Muted class="font-mono">{props.path}</Muted>
          <Problem message={diff.error()} />
          <If when={!diff.data() && diff.busy()}>
            <Muted>Loading…</Muted>
          </If>
          <If when={file()?.binary}>
            <Muted>A binary file: there are no lines to show.</Muted>
          </If>
          <If when={file()?.omitted}>
            <Muted>◇ This file's changes are too large to send to the phone.</Muted>
          </If>
        </View>
        <List each={rows()} keyExtractor={(r) => r.id} estimatedItemSize={22} class="flex-1">
          {(row) => (
            <If
              when={row().kind === "line"}
              else={
                <View class="bg-muted px-3 py-1.5">
                  <Text class="font-mono text-xs text-muted-foreground line-clamp-1">
                    {row().kind === "hunk" ? (row() as { header: string }).header : ""}
                  </Text>
                </View>
              }
            >
              <Button
                onPress={() => open(row())}
                accessibilityLabel={(() => {
                  const r = row();
                  if (r.kind !== "line") return "";
                  const n = r.k === "-" ? r.o : r.n;
                  const c = count(r);
                  return `${lineKind(r.k)} line ${n ?? ""}: ${r.t}${c ? `, ${c} comments` : ""}`;
                })()}
                class={(() => {
                  const r = row();
                  const tint = r.kind === "line" && r.k === "+" ? "bg-sky-500/15" : r.kind === "line" && r.k === "-" ? "bg-orange-500/15" : "";
                  return `flex-row items-start ${tint} active:bg-muted`;
                })()}
              >
                <Text class="w-10 pr-1 text-right font-mono text-xs text-muted-foreground">
                  {(() => {
                    const r = row();
                    return r.kind === "line" && r.o != null ? String(r.o) : "";
                  })()}
                </Text>
                <Text class="w-10 pr-1 text-right font-mono text-xs text-muted-foreground">
                  {(() => {
                    const r = row();
                    return r.kind === "line" && r.n != null ? String(r.n) : "";
                  })()}
                </Text>
                <Text class="w-4 font-mono text-xs font-bold text-foreground">
                  {(() => {
                    const r = row();
                    return r.kind === "line" ? (r.k === "+" ? "+" : r.k === "-" ? "−" : " ") : "";
                  })()}
                </Text>
                <Text class="flex-1 pr-2 font-mono text-xs text-foreground">
                  {(() => {
                    const r = row();
                    return r.kind === "line" ? r.t : "";
                  })()}
                </Text>
                <If when={count(row()) > 0}>
                  <Text class="pr-2 text-xs font-semibold text-foreground">{`◆ ${count(row())}`}</Text>
                </If>
              </Button>
            </If>
          )}
        </List>
      </View>
    </Page>
  );
}
