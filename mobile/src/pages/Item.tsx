// One worktree: the question to answer, the agent's report, the review,
// comments, commits and activity. Landing stays on the computer.
import { effect, Scroll, signal, Text, View } from "nsh";
import { Input } from "nsh/base";
import { CommentThread } from "../comments";
import { fuji, messageOf } from "../link";
import { loader } from "../load";
import { ago, plural, shortOid } from "../model";
import { nav } from "../nav";
import type { ItemDetail, Verdict } from "../proto";
import { hasTerminals, refresh } from "../store";
import { shellOpener } from "./Terminals";
import { Btn, Card, Muted, Page, Problem, Section, StateBadge } from "../ui";

function Stats(props: { d: ItemDetail }) {
  const i = () => props.d.item;
  const parts = () =>
    [
      `${i().key} → ${props.d.base}`,
      plural(i().ahead, "commit") + " ahead",
      i().behind ? `${i().behind} behind` : "",
      i().files ? `${plural(i().files, "file")}, +${i().insertions} −${i().deletions}` : "",
    ].filter(Boolean);
  const warnings = () =>
    [
      i().conflicts ? `⚠ ${plural(i().conflicts, "file")} would conflict with ${props.d.base}` : "",
      i().dirty ? `◇ ${plural(i().dirty, "uncommitted path")} in the worktree` : "",
    ].filter(Boolean);
  return (
    <View class="gap-1">
      <Muted class="font-mono">{parts().join(" · ")}</Muted>
      <Each of={warnings()}>{(w) => <Text class="text-sm text-foreground">{w()}</Text>}</Each>
    </View>
  );
}

function Question(props: { d: ItemDetail; onDone: () => void }) {
  const draft = signal("");
  const busy = signal(false);
  const error = signal<string | null>(null);
  const send = async () => {
    busy.set(true);
    error.set(null);
    try {
      await fuji.answer(props.d.repo, props.d.item.key, draft());
      draft.set("");
      props.onDone();
    } catch (e) {
      error.set(messageOf(e));
    } finally {
      busy.set(false);
    }
  };
  return (
    <Section title={`? ${props.d.report?.agent || props.d.item.agent || "The agent"} asks`}>
      <Card>
        <Text class="text-base text-foreground">
          {props.d.item.question ?? ""}
        </Text>
        <Input
          testID="answer"
          value={draft()}
          onChange={({ value }) => draft.set(value)}
          placeholder="Your answer"
          multiline
          class="min-h-24 rounded-lg border border-input px-3 py-2 text-foreground"
        />
        <Btn kind="primary" label="Send answer" busy={busy()} disabled={!draft().trim()} onPress={() => void send()} />
        <Muted>The agent reads your answer through Fuji.</Muted>
        <Problem message={error()} />
      </Card>
    </Section>
  );
}

function Review(props: { d: ItemDetail; onDone: () => void }) {
  const busy = signal<Verdict | "clear" | null>(null);
  const error = signal<string | null>(null);
  // The head the phone showed: Fuji refuses the review if the branch moved since.
  const head = () => props.d.item.head;
  const send = async (verdict: Verdict | null) => {
    busy.set(verdict ?? "clear");
    error.set(null);
    try {
      await fuji.review(props.d.repo, props.d.item.key, verdict, head());
      props.onDone();
    } catch (e) {
      error.set(messageOf(e));
    } finally {
      busy.set(null);
    }
  };
  const current = () => {
    const r = props.d.review;
    if (!r) return "Not reviewed yet.";
    const what = r.verdict === "approved" ? "✓ You approved" : "↺ You requested changes on";
    return `${what} ${shortOid(r.head)}, ${ago(r.at)}${r.current ? "." : " — there are newer commits since."}`;
  };
  return (
    <Section title="Review">
      <Card>
        <Text class="text-foreground">{current()}</Text>
        <Btn
          label={`Review changes (${plural(props.d.item.files, "file")})`}
          onPress={() => nav.push({ name: "files", repo: props.d.repo, key: props.d.item.key })}
        />
        <View class="flex-row gap-2">
          <Btn
            class="flex-1"
            kind="primary"
            label="✓ Approve"
            busy={busy() === "approved"}
            disabled={busy() !== null || !head()}
            onPress={() => void send("approved")}
          />
          <Btn
            class="flex-1"
            label="↺ Request changes"
            busy={busy() === "changes_requested"}
            disabled={busy() !== null || !head()}
            onPress={() => void send("changes_requested")}
          />
        </View>
        <If when={props.d.review}>
          <Btn kind="plain" label="Clear review" disabled={busy() !== null} onPress={() => void send(null)} />
        </If>
        <Muted>{`For commit ${shortOid(head())}. Landing and merging stay on the computer.`}</Muted>
        <Problem message={error()} />
      </Card>
    </Section>
  );
}

export function ItemPage(props: { repo: string; itemKey: string }) {
  const { data, error, busy, load } = loader(props.repo, () => fuji.item(props.repo, props.itemKey));
  const shell = shellOpener();
  const reload = () => {
    void load();
    void refresh();
  };
  // Opening it reads it: mark it read once, the first time it shows as unread.
  let marked = false;
  effect(() => {
    const v = data();
    if (v?.item.unread && !marked) {
      marked = true;
      void fuji.markRead(props.repo, props.itemKey).then(
        () => void refresh(),
        () => {},
      );
    }
  });
  const openComments = () => (data()?.comments ?? []).filter((c) => !c.resolved);
  const resolvedComments = () => (data()?.comments ?? []).filter((c) => c.resolved);

  return (
    <Page title={data()?.item.title || props.itemKey}>
      <Scroll class="flex-1" refreshing={busy() && data() !== null} onRefresh={reload}>
        <View class="gap-5 p-4 pb-[calc(env(safe-area-inset-bottom)+16px)]">
          <Problem message={error()} />
          <If when={!data() && busy()}>
            <Muted>Loading…</Muted>
          </If>
          <If when={data()}>
            {(v) => (
              <View class="gap-5">
                <View class="gap-2">
                  <StateBadge state={v().item.state} glyph={v().item.glyph} label={v().item.label} />
                  <Text role="header" class="text-xl font-semibold text-foreground">
                    {v().item.title || v().item.key}
                  </Text>
                  <Stats d={v()} />
                </View>

                <If when={v().item.state === "needs_input" && v().item.question}>
                  <Question d={v()} onDone={reload} />
                </If>

                <If when={v().answers.length > 0}>
                  <Section title="Your answers">
                    <Each of={v().answers}>
                      {(a) => (
                        <Card>
                          <Text class="text-foreground">{a().body}</Text>
                          <Muted>{`${ago(a().at)}${a().via ? ` · from ${a().via}` : ""}`}</Muted>
                        </Card>
                      )}
                    </Each>
                  </Section>
                </If>

                <If when={v().report}>
                  {(r) => (
                    <Section title={`Report · ${r().agent || "agent"} · ${ago(r().at)}`}>
                      <Card>
                        <Text class="font-medium text-foreground">{r().title}</Text>
                        <Text class="text-foreground">
                          {r().summary || "No summary."}
                        </Text>
                      </Card>
                    </Section>
                  )}
                </If>

                <Review d={v()} onDone={reload} />

                <If when={hasTerminals()}>
                  <Btn
                    label="Open a shell here"
                    busy={shell.busy() !== null}
                    onPress={() => void shell.open(props.itemKey, props.repo, props.itemKey)}
                  />
                  <Problem message={shell.error()} />
                </If>

                <Section title={`Comments · ${openComments().length} open`}>
                  <If when={v().comments.length === 0}>
                    <Muted class="px-1">No comments. Tap a line in the changes to comment on it.</Muted>
                  </If>
                  <Each of={openComments()} key={(c) => c.id}>
                    {(c) => <CommentThread repo={props.repo} itemKey={props.itemKey} comment={c()} showPlace onChanged={reload} />}
                  </Each>
                  <Each of={resolvedComments()} key={(c) => c.id}>
                    {(c) => <CommentThread repo={props.repo} itemKey={props.itemKey} comment={c()} showPlace onChanged={reload} />}
                  </Each>
                </Section>

                <If when={v().commits.length > 0}>
                  <Section title={`Commits · ${v().commits.length}`}>
                    <Card>
                      <Each of={v().commits} key={(c) => c.oid}>
                        {(c) => (
                          <View class="gap-0.5">
                            <Text class="text-foreground">{c().subject}</Text>
                            <Muted class="font-mono">{`${shortOid(c().oid)} · ${c().author} · ${ago(c().time)}`}</Muted>
                          </View>
                        )}
                      </Each>
                    </Card>
                  </Section>
                </If>

                <If when={v().activity.length > 0}>
                  <Section title="Activity">
                    <Card>
                      <Each of={[...v().activity].reverse()}>
                        {(a) => (
                          <View class="flex-row gap-2">
                            <Text class="text-sm text-muted-foreground">{a().author === "you" ? "You" : "Agent"}</Text>
                            <Text class="flex-1 text-sm text-foreground">{a().text}</Text>
                            <Muted>{ago(a().at)}</Muted>
                          </View>
                        )}
                      </Each>
                    </Card>
                  </Section>
                </If>
              </View>
            )}
          </If>
        </View>
      </Scroll>
    </Page>
  );
}
