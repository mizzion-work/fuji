// A line comment's thread: its code, the conversation, reply and resolve.
import { signal, Text, View } from "nsh";
import { Input } from "nsh/base";
import { fuji, messageOf } from "./link";
import { ago } from "./model";
import type { Author, CommentView } from "./proto";
import { Btn, Card, Muted, Problem } from "./ui";

const who = (a: Author) => (a === "you" ? "You" : "Agent");

export function CommentThread(props: {
  repo: string;
  itemKey: string;
  comment: CommentView;
  showPlace?: boolean;
  onChanged: () => void;
}) {
  const c = () => props.comment;
  const replying = signal(false);
  const draft = signal("");
  const busy = signal(false);
  const error = signal<string | null>(null);

  const run = async (work: () => Promise<unknown>) => {
    busy.set(true);
    error.set(null);
    try {
      await work();
      props.onChanged();
      return true;
    } catch (e) {
      error.set(messageOf(e));
      return false;
    } finally {
      busy.set(false);
    }
  };

  const sendReply = async () => {
    if (!draft().trim()) return;
    if (await run(() => fuji.reply(props.repo, props.itemKey, c().id, draft()))) {
      draft.set("");
      replying.set(false);
    }
  };

  const tags = () =>
    [c().resolved ? "✓ Resolved" : "◇ Open", c().outdated ? "Outdated" : ""].filter(Boolean).join(" · ");

  return (
    <Card>
      <If when={props.showPlace}>
        <Muted class="font-mono">{`${c().path}:${c().line}${c().side === "old" ? " (old)" : ""}`}</Muted>
      </If>
      <If when={c().code}>
        <Text class="rounded bg-muted px-2 py-1 font-mono text-xs text-foreground line-clamp-3">
          {c().code}
        </Text>
      </If>
      <View class="flex-row items-center justify-between">
        <Text class="text-sm font-semibold text-foreground">{`${who(c().author)} · ${ago(c().at)}`}</Text>
        <Muted>{tags()}</Muted>
      </View>
      <Text class="text-foreground">
        {c().body}
      </Text>
      <Each of={c().replies}>
        {(r) => (
          <View class="gap-0.5 border-l-2 border-border pl-3">
            <Text class="text-sm font-semibold text-foreground">{`${who(r().author)} · ${ago(r().at)}`}</Text>
            <Text class="text-foreground">
              {r().body}
            </Text>
          </View>
        )}
      </Each>
      <If when={replying()}>
        <Input
          value={draft()}
          onChange={({ value }) => draft.set(value)}
          placeholder="Reply"
          multiline
          autoFocus
          class="min-h-16 rounded-lg border border-input px-3 py-2 text-foreground"
        />
      </If>
      <View class="flex-row gap-2">
        <If
          when={replying()}
          else={<Btn kind="plain" label="Reply" onPress={() => replying.set(true)} disabled={busy()} />}
        >
          <Btn kind="primary" label="Send reply" onPress={() => void sendReply()} busy={busy()} disabled={!draft().trim()} />
          <Btn kind="plain" label="Cancel" onPress={() => replying.set(false)} />
        </If>
        <View class="flex-1" />
        <Btn
          kind="plain"
          label={c().resolved ? "Reopen" : "Resolve"}
          disabled={busy()}
          onPress={() => void run(() => fuji.resolve(props.repo, props.itemKey, c().id, !c().resolved))}
        />
      </View>
      <Problem message={error()} />
    </Card>
  );
}
