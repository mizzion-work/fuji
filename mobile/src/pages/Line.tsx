// Commenting on one line: its code, the threads already on it, a new comment.
import { Scroll, signal, Text, View } from "nsh";
import { Input } from "nsh/base";
import { CommentThread } from "../comments";
import { fuji, messageOf } from "../link";
import { loader } from "../load";
import { commentsOn, shortOid } from "../model";
import { nav } from "../nav";
import type { Side } from "../proto";
import { refresh } from "../store";
import { Btn, Card, Muted, Page, Problem, Section } from "../ui";

export function LinePage(props: {
  repo: string;
  itemKey: string;
  path: string;
  side: Side;
  line: number;
  code: string;
  head: string;
}) {
  const item = loader(props.repo, () => fuji.item(props.repo, props.itemKey));
  const threads = () => commentsOn(item.data()?.comments ?? [], props.path, props.side, props.line);
  const draft = signal("");
  const busy = signal(false);
  const error = signal<string | null>(null);
  const reload = () => {
    void item.load();
    void refresh();
  };
  const send = async () => {
    busy.set(true);
    error.set(null);
    try {
      await fuji.comment(props.repo, props.itemKey, props.path, props.side, props.line, draft(), props.head);
      draft.set("");
      void refresh();
      nav.pop();
    } catch (e) {
      error.set(messageOf(e));
    } finally {
      busy.set(false);
    }
  };
  return (
    <Page title={`Line ${props.line}`}>
      <Scroll class="flex-1" keyboardDismissMode="interactive">
        <View class="gap-5 p-4 pb-[calc(env(safe-area-inset-bottom)+16px)]">
          <View class="gap-1">
            <Muted class="font-mono">{`${props.path}:${props.line}${props.side === "old" ? " (old)" : ""}`}</Muted>
            <Text class="rounded bg-muted px-2 py-1.5 font-mono text-xs text-foreground">
              {props.code || " "}
            </Text>
          </View>

          <If when={threads().length > 0}>
            <Section title="On this line">
              <Each of={threads()} key={(c) => c.id}>
                {(c) => <CommentThread repo={props.repo} itemKey={props.itemKey} comment={c()} onChanged={reload} />}
              </Each>
            </Section>
          </If>

          <Section title="New comment">
            <Card>
              <Input
                testID="comment"
                value={draft()}
                onChange={({ value }) => draft.set(value)}
                placeholder="What should the agent change, or why?"
                multiline
                autoFocus
                class="min-h-24 rounded-lg border border-input px-3 py-2 text-foreground"
              />
              <Btn kind="primary" label="Comment" busy={busy()} disabled={!draft().trim()} onPress={() => void send()} />
              <Muted>{`On commit ${shortOid(props.head)}. If the branch has moved since, Fuji asks you to reload.`}</Muted>
              <Problem message={error()} />
            </Card>
          </Section>
        </View>
      </Scroll>
    </Page>
  );
}
