// A terminal that fills the page, with a row of the keys a phone's keyboard
// lacks. What it is connected to is the caller's (`connect`).
import { cleanup, colorScheme, effect, keyboardFrame, lifecycle, network, safeAreaInsets, Scroll, signal, Text, untracked, View } from "nsh";
import { Button, Terminal, type TerminalRef } from "nsh/base";
import { TerminalEmulation } from "fuji-link";
import { messageOf } from "./link";
import { type Arrow, ansiColors, arrowKey, type Connect, ctrlKey, CursorKeys, type Size, type TerminalLink } from "./terminal";
import { Btn } from "./ui";

type Status =
  | { kind: "connecting" }
  | { kind: "on" }
  | { kind: "reconnecting"; message: string }
  | { kind: "exited"; label: string }
  | { kind: "ended"; message: string };

function Key(props: { label: string; name?: string; pressed?: boolean; onPress: () => void }) {
  return (
    <Button
      onPress={props.onPress}
      accessibilityLabel={props.name ?? props.label}
      accessibilityState={{ selected: props.pressed ?? false }}
      class={
        props.pressed
          ? "h-10 min-w-11 items-center justify-center rounded-lg bg-primary px-3"
          : "h-10 min-w-11 items-center justify-center rounded-lg bg-muted px-3 active:opacity-60"
      }
    >
      <Text class={props.pressed ? "font-semibold text-primary-foreground" : "text-foreground"}>{props.label}</Text>
    </Button>
  );
}

const ARROWS: readonly { arrow: Arrow; label: string; name: string }[] = [
  { arrow: "left", label: "←", name: "Left" },
  { arrow: "down", label: "↓", name: "Down" },
  { arrow: "up", label: "↑", name: "Up" },
  { arrow: "right", label: "→", name: "Right" },
];
/** Characters phone keyboards hide a page or two away. */
const SYMBOLS = ["|", "/", "-", "~"];

const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

export function TerminalScreen(props: { connect: Connect; label: string }) {
  const status = signal<Status>({ kind: "connecting" });
  // Ctrl waits for the next key, as on a phone's Shift.
  const ctrl = signal(false);
  const cursorKeys = new CursorKeys();
  let terminal: TerminalRef | null = null;
  let link: TerminalLink | null = null;
  let size: Size | null = null;
  let connecting = false;
  let closed = false;

  const listen = async (from: TerminalLink) => {
    while (!closed && link === from) {
      const updates = await from.next();
      if (closed || link !== from) return;
      if (updates.length === 0) await sleep(50);
      for (const u of updates) {
        switch (u.kind) {
          case "screen":
          case "output": {
            // One write for the reset and the new screen: a terminal that is
            // empty in between loses its place at the end.
            const data = u.kind === "screen" ? `\x1bc${u.data}` : u.data;
            cursorKeys.read(data);
            terminal?.write(data);
            if (status().kind !== "exited") status.set({ kind: "on" });
            break;
          }
          case "ended":
            status.set(u);
            return;
          default:
            status.set(u);
        }
      }
    }
  };

  const connect = async () => {
    if (!size || connecting || closed) return;
    connecting = true;
    link?.detach();
    link = null;
    status.set({ kind: "connecting" });
    const asked = size;
    try {
      const made = await props.connect(asked);
      if (closed) {
        made.detach();
        return;
      }
      link = made;
      if (size !== asked) made.resize(size);
      listen(made).catch((e) => status.set({ kind: "ended", message: messageOf(e) }));
    } catch (e) {
      if (!closed) status.set({ kind: "ended", message: messageOf(e) });
    } finally {
      connecting = false;
    }
  };

  const onResize = (next: Size) => {
    size = { cols: next.cols, rows: next.rows };
    if (link) link.resize(size);
    else if (status().kind === "connecting") void connect();
  };

  const send = (data: string) => {
    link?.input(data);
  };

  const onData = (data: string) => {
    if (untracked(ctrl)) {
      const key = ctrlKey(data);
      ctrl.set(false);
      if (key !== null) {
        send(key);
        // The keyboard must not go on composing a word from the letter.
        terminal?.clearInput();
        return;
      }
    }
    send(data);
  };

  /** A key of the row that types no text. */
  const press = (data: string) => {
    ctrl.set(false);
    send(data);
    terminal?.clearInput();
  };

  // Back in front, or the network changed or went: don't wait for a timeout.
  let away = false;
  effect(() => {
    if (lifecycle() === "background") away = true;
    else if (lifecycle() === "active" && away) {
      away = false;
      link?.wake();
    }
  });
  let route: string | null = null;
  effect(() => {
    const n = network();
    const now = `${n.online} ${n.kind}`;
    if (route !== null && route !== now) link?.wake();
    route = now;
  });
  cleanup(() => {
    closed = true;
    link?.detach();
  });

  const bottom = safeAreaInsets();
  const banner = () => {
    const s = status();
    switch (s.kind) {
      case "connecting":
        return "◌ Connecting…";
      case "reconnecting":
        return `○ ${s.message} Trying again…`;
      case "exited":
        return `■ The program ended (${s.label}).`;
      case "ended":
        return `■ ${s.message}`;
      case "on":
        return null;
    }
  };

  return (
    <View class="flex-1" style={{ paddingBottom: Math.max(keyboardFrame().height, bottom().bottom) }}>
      <If when={banner()}>
        <View testID="terminal-status" class="flex-row items-center gap-2 border-b border-border bg-muted px-4 py-2">
          <Text accessibilityLiveRegion="polite" class="flex-1 text-sm text-foreground">
            {banner() ?? ""}
          </Text>
          <If when={status().kind === "ended"}>
            <Btn kind="plain" label="Try again" onPress={() => void connect()} />
          </If>
        </View>
      </If>
      <TerminalEmulation ansi={ansiColors(colorScheme())} class="flex-1">
        <Terminal
          ref={(r) => {
            terminal = r;
          }}
          testID="terminal"
          class="flex-1 px-1"
          accessibilityLabel={props.label}
          scrollback={5000}
          fontSize={12}
          lineHeight={17}
          // Letters reach the program as they are typed (Tab completes a word
          // the keyboard still composes; an agent reads a "y" without a space).
          sendComposing
          cursorClass="bg-foreground/50"
          onData={({ data }) => onData(data)}
          onResize={onResize}
        />
      </TerminalEmulation>
      <Scroll horizontal keyboardShouldPersistTaps="always" class="flex-none border-t border-border">
        <View testID="terminal-keys" class="flex-row gap-1.5 px-2 py-1.5">
          <Key label="Esc" name="Escape" onPress={() => press("\x1b")} />
          <Key label="Tab" onPress={() => press("\t")} />
          <Key label="Ctrl" name="Control" pressed={ctrl()} onPress={() => ctrl.set(!ctrl())} />
          <Each of={ARROWS}>
            {(a) => (
              <Key
                label={a().label}
                name={a().name}
                onPress={() => press(arrowKey(a().arrow, cursorKeys.application, ctrl()))}
              />
            )}
          </Each>
          <Key label="^C" name="Control C" onPress={() => press("\x03")} />
          <Each of={SYMBOLS}>{(s) => <Key label={s()} onPress={() => onData(s())} />}</Each>
        </View>
      </Scroll>
    </View>
  );
}
