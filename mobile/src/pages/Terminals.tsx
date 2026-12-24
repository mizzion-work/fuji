// The computer's terminals: those open in Fuji, the shells phones opened,
// and where to open a new one. Everything here is refused by the computer
// unless Settings ▸ Mobile ▸ Terminal is on there.
import { effect, Scroll, signal, Text, untracked, View } from "nsh";
import { AlertDialog, Button } from "nsh/base";
import { fuji, messageOf } from "../link";
import { nav } from "../nav";
import type { TerminalInfo, TerminalsView } from "../proto";
import { computer, overview } from "../store";
import { fujiTerminal } from "../terminal";
import { TerminalScreen } from "../TerminalScreen";
import { Btn, Card, Muted, Page, Problem, Section } from "../ui";

/** Opens a shell on the computer and shows it. */
export function shellOpener() {
  const busy = signal<string | null>(null);
  const error = signal<string | null>(null);
  const open = async (place: string, repo?: string, key?: string) => {
    busy.set(place);
    error.set(null);
    try {
      const { id } = await fuji.openTerminal(repo, key);
      nav.push({ name: "terminal", id, title: place });
    } catch (e) {
      error.set(messageOf(e));
    } finally {
      busy.set(null);
    }
  };
  return { busy, error, open };
}

function Row(props: { t: TerminalInfo; onEnd?: () => void }) {
  return (
    <View class="flex-row items-center border-b border-border">
      <Button
        onPress={() => nav.push({ name: "terminal", id: props.t.id, title: props.t.name })}
        accessibilityLabel={[props.t.name, props.t.place, props.t.label].join(", ")}
        class="flex-1 gap-1 px-4 py-3 active:bg-muted"
      >
        <Text class="text-base font-medium text-foreground line-clamp-1">{props.t.name}</Text>
        <Muted>{`${props.t.glyph} ${props.t.label} · ${props.t.place}`}</Muted>
      </Button>
      <If when={props.onEnd}>
        <Btn
          kind="plain"
          class="mr-2"
          label="End"
          accessibilityLabel={`End ${props.t.name}, ${props.t.place}`}
          onPress={() => props.onEnd?.()}
        />
      </If>
    </View>
  );
}

export function TerminalsPage() {
  const data = signal<TerminalsView | null>(null);
  const error = signal<string | null>(null);
  const busy = signal(false);
  const shell = shellOpener();
  const load = async () => {
    busy.set(true);
    try {
      data.set(await fuji.terminals());
      error.set(null);
    } catch (e) {
      error.set(messageOf(e));
    } finally {
      busy.set(false);
    }
  };
  // Also when the person comes back from a terminal.
  effect(() => {
    const top = nav.routes().at(-1);
    if (top?.name === "terminals") untracked(() => void load());
  });

  const end = async (t: TerminalInfo) => {
    const { action } = await AlertDialog.show({
      title: "End this shell?",
      description: `${t.place}. What runs in it stops.`,
      actions: [
        { id: "cancel", label: "Cancel", role: "cancel" },
        { id: "end", label: "End", role: "destructive" },
      ],
    });
    if (action !== "end") return;
    try {
      await fuji.closeTerminal(t.id);
    } catch (e) {
      error.set(messageOf(e));
    }
    void load();
  };

  const tabs = () => (data()?.terminals ?? []).filter((t) => !t.phone);
  const shells = () => (data()?.terminals ?? []).filter((t) => t.phone);
  const places = () => (overview()?.repos ?? []).map((r) => ({ id: r.id, name: r.name }));

  return (
    <Page title="Terminals" testID="terminals">
      <Scroll class="flex-1" refreshing={busy() && data() !== null} onRefresh={() => void load()}>
        <View class="gap-5 py-4 pb-[calc(env(safe-area-inset-bottom)+16px)]">
          <If when={error() || shell.error()}>
            <View class="px-4">
              <Problem message={error() ?? shell.error()} />
            </View>
          </If>
          <If when={!data() && busy()}>
            <Muted class="px-4">Loading…</Muted>
          </If>

          <If when={data() && !data()?.allowed}>
            <View class="px-4">
              <Card>
                <Text class="font-medium text-foreground">○ Terminal is off on this computer</Text>
                <Muted>
                  {`To use it, open Fuji on ${computer() ?? "the computer"} and turn on Settings ▸ Mobile ▸ Terminal. ` +
                    "Anyone holding this phone can then run commands there."}
                </Muted>
                <Btn label="Check again" busy={busy()} onPress={() => void load()} />
              </Card>
            </View>
          </If>

          <If when={data()?.allowed}>
            <Section inset title="Open in Fuji">
              <If when={tabs().length > 0} else={<Muted class="px-4">No terminal is open in Fuji.</Muted>}>
                <View class="border-t border-border">
                  <Each of={tabs()} key={(t) => t.id}>
                    {(t) => <Row t={t()} />}
                  </Each>
                </View>
              </If>
            </Section>

            <If when={shells().length > 0}>
              <Section inset title="Opened from a phone">
                <View class="border-t border-border">
                  <Each of={shells()} key={(t) => t.id}>
                    {(t) => <Row t={t()} onEnd={() => void end(t())} />}
                  </Each>
                </View>
              </Section>
            </If>

            <Section inset title="New shell in">
              <View class="gap-2 px-4">
                <Btn
                  label="Home folder"
                  busy={shell.busy() === "Home folder"}
                  disabled={shell.busy() !== null}
                  onPress={() => void shell.open("Home folder")}
                />
                <Each of={places()} key={(p) => p.id}>
                  {(p) => (
                    <Btn
                      label={p().name}
                      accessibilityLabel={`New shell in ${p().name}`}
                      busy={shell.busy() === p().name}
                      disabled={shell.busy() !== null}
                      onPress={() => void shell.open(p().name, p().id)}
                    />
                  )}
                </Each>
                <Muted>A shell keeps running on the computer when you leave it, until you end it here.</Muted>
              </View>
            </Section>
          </If>
        </View>
      </Scroll>
    </Page>
  );
}

export function TerminalPage(props: { id: number; title: string }) {
  return (
    <Page title={props.title}>
      <TerminalScreen connect={fujiTerminal(props.id)} label={`Terminal, ${props.title}`} />
    </Page>
  );
}
