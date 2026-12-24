// The inbox: every worktree Fuji shares, what needs you first.
import { Scroll, Text, View } from "nsh";
import { Button } from "nsh/base";
import { type Entry, ago, inbox, plural } from "../model";
import { nav } from "../nav";
import { computer, hasTerminals, loadError, loading, online, overview, refresh, streamError } from "../store";
import { Btn, Muted, Problem, Page, Section, StateBadge, UnreadMark } from "../ui";

function Row(props: { entry: Entry; showRepo: boolean }) {
  const item = () => props.entry.item;
  const label = () =>
    [item().title || item().key, item().label, item().unread ? "unread" : ""].filter(Boolean).join(", ");
  return (
    <Button
      onPress={() => nav.push({ name: "item", repo: props.entry.repo, key: item().key })}
      accessibilityLabel={label()}
      class="gap-1.5 border-b border-border px-4 py-3 active:bg-muted"
    >
      <View class="flex-row items-center gap-2">
        <StateBadge state={item().state} glyph={item().glyph} label={item().label} />
        <If when={item().unread}>
          <UnreadMark />
        </If>
        <View class="flex-1" />
        <Muted>{ago(item().updated)}</Muted>
      </View>
      <Text class="text-base font-medium text-foreground line-clamp-2">
        {item().title || item().key}
      </Text>
      <If when={item().question}>
        <Text class="text-sm text-foreground line-clamp-2">{`“${item().question ?? ""}”`}</Text>
      </If>
      <Muted>
        {[
          props.showRepo ? props.entry.repoName : "",
          item().key,
          item().agent,
          item().files ? plural(item().files, "file") : "",
          item().open_comments ? plural(item().open_comments, "open comment") : "",
          item().conflicts ? `⚠ ${plural(item().conflicts, "conflict")}` : "",
        ]
          .filter(Boolean)
          .join(" · ")}
      </Muted>
    </Button>
  );
}

export function Inbox() {
  const data = () => inbox(overview());
  const status = () => {
    if (online() === "offline") return `○ Offline: ${streamError() ?? "can't reach the computer"}`;
    if (online() === "online") return `● Connected to ${computer() ?? "your computer"}`;
    return `◌ Connecting to ${computer() ?? "your computer"}…`;
  };
  return (
    <Page
      title="Inbox"
      testID="inbox"
      right={<Btn kind="plain" label="Settings" onPress={() => nav.push({ name: "settings" })} />}
    >
      <Scroll class="flex-1" refreshing={loading()} onRefresh={() => void refresh()}>
        <View class="gap-5 py-4 pb-[env(safe-area-inset-bottom)]">
          <View class="gap-2 px-4">
            <Muted>{status()}</Muted>
            <Problem message={loadError()} />
            <If when={hasTerminals()}>
              <Btn label="Terminals" onPress={() => nav.push({ name: "terminals" })} />
            </If>
          </View>

          <If when={!overview() && loading()}>
            <Muted class="px-4">Loading…</Muted>
          </If>

          <If when={overview() && data().total === 0}>
            <View class="gap-1 px-4">
              <Text class="text-foreground">No worktrees yet.</Text>
              <Muted>Open a repository with a worktree board in Fuji, and its agents show up here.</Muted>
            </View>
          </If>

          <If when={data().needsYou.length > 0}>
            <Section inset title={`Needs you · ${data().needsYou.length}`}>
              <View class="border-t border-border">
                <Each of={data().needsYou} key={(e) => `${e.repo}/${e.item.key}`}>
                  {(e) => <Row entry={e()} showRepo />}
                </Each>
              </View>
            </Section>
          </If>

          <If when={overview() && data().total > 0 && data().needsYou.length === 0}>
            <View class="px-4">
              <Text class="text-foreground">✓ Nothing needs you right now.</Text>
            </View>
          </If>

          <Each of={data().repos} key={(r) => r.id}>
            {(r) => (
              <If when={r().entries.length > 0 || r().error}>
                <Section inset title={r().name}>
                  <View class="gap-2">
                    <If when={r().error}>
                      <View class="px-4">
                        <Problem message={r().error} />
                      </View>
                    </If>
                    <View class="border-t border-border">
                      <Each of={r().entries} key={(e) => e.item.key}>
                        {(e) => <Row entry={e()} showRepo={false} />}
                      </Each>
                    </View>
                  </View>
                </Section>
              </If>
            )}
          </Each>
        </View>
      </Scroll>
    </Page>
  );
}
