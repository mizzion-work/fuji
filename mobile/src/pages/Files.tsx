// The worktree's changes against its base: one row per file.
import { Scroll, Text, View } from "nsh";
import { Button } from "nsh/base";
import { fuji } from "../link";
import { loader } from "../load";
import { plural, shortOid } from "../model";
import { nav } from "../nav";
import { Muted, Page, Problem } from "../ui";

/** A change in a letter and a word, as `git status` says it. */
export function changeName(change: string): string {
  switch (change) {
    case "added":
      return "A · Added";
    case "deleted":
      return "D · Deleted";
    case "renamed":
      return "R · Renamed";
    case "copied":
      return "C · Copied";
    case "type_changed":
      return "T · Type changed";
    default:
      return "M · Modified";
  }
}

export function FilesPage(props: { repo: string; itemKey: string }) {
  const { data, error, busy, load } = loader(props.repo, () => fuji.diff(props.repo, props.itemKey));
  return (
    <Page title="Changes">
      <Scroll class="flex-1" refreshing={busy() && data() !== null} onRefresh={() => void load()}>
        <View class="gap-3 py-4 pb-[env(safe-area-inset-bottom)]">
          <View class="gap-2 px-4">
            <Problem message={error()} />
            <If when={!data() && busy()}>
              <Muted>Loading…</Muted>
            </If>
            <If when={data()}>
              {(d) => (
                <View class="gap-1">
                  <Muted class="font-mono">{`${props.itemKey} @ ${shortOid(d().head)} against ${d().base}`}</Muted>
                  <Muted>{plural(d().files.length, "file") + " changed. Tap a file, then a line to comment on it."}</Muted>
                  <If when={d().truncated}>
                    <Muted>◇ Some files were too large to send at once; they load when you open them.</Muted>
                  </If>
                </View>
              )}
            </If>
          </View>
          <View class="border-t border-border">
            <Each of={data()?.files ?? []} key={(f) => f.path}>
              {(f) => (
                <Button
                  onPress={() => nav.push({ name: "file", repo: props.repo, key: props.itemKey, path: f().path })}
                  accessibilityLabel={`${f().path}, ${changeName(f().change)}, ${f().additions} added, ${f().deletions} removed`}
                  class="gap-1 border-b border-border px-4 py-3 active:bg-muted"
                >
                  <Text class="font-mono text-sm text-foreground line-clamp-2">
                    {f().path}
                  </Text>
                  <Muted>
                    {[
                      changeName(f().change),
                      f().old_path ? `from ${f().old_path}` : "",
                      f().binary ? "binary" : `+${f().additions} −${f().deletions}`,
                    ]
                      .filter(Boolean)
                      .join(" · ")}
                  </Muted>
                </Button>
              )}
            </Each>
          </View>
        </View>
      </Scroll>
    </Page>
  );
}
