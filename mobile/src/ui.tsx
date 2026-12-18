// Shared pieces of the screens. State is always a glyph and a word, never a
// colour alone (no red/green pairs anywhere): the person using this is
// red–green colour blind.
import { colorScheme, Text, View } from "nsh";
import { Button, NavPage } from "nsh/base";
import type { JSX } from "nsh/types";
import { needsYou } from "./model";
import type { State } from "./proto";
import { nav } from "./nav";

/** A state as Fuji names it: its glyph and its label, in a pill. Needs-you states are filled. */
export function StateBadge(props: { state: State; glyph: string; label: string }) {
  return (
    <View
      accessibilityLabel={props.label}
      class={
        needsYou(props.state)
          ? "flex-row items-center gap-1 self-start rounded-full bg-primary px-2.5 py-0.5"
          : "flex-row items-center gap-1 self-start rounded-full border border-border px-2.5 py-0.5"
      }
    >
      <Text class={needsYou(props.state) ? "text-sm text-primary-foreground" : "text-sm text-foreground"}>
        {`${props.glyph} ${props.label}`}
      </Text>
    </View>
  );
}

/** "New" with a dot: unread is said in words too. */
export function UnreadMark() {
  return (
    <View accessibilityLabel="Unread" class="flex-row items-center gap-1">
      <View class="size-2 rounded-full bg-foreground" />
      <Text class="text-xs font-semibold text-foreground">New</Text>
    </View>
  );
}

/** The page's header on the desktops and the web; iOS and Android draw the system's from the title. */
function DesktopHeader(props: { title: string; right?: JSX.Element }) {
  return (
    <View class="flex-row items-center gap-3 border-b border-border px-4 py-3">
      <If when={nav.routes().length > 1}>
        <Button onPress={() => nav.pop()} class="active:opacity-60">
          <Text class="text-primary">‹ Back</Text>
        </Button>
      </If>
      <Text class="flex-1 font-semibold text-foreground line-clamp-1">
        {props.title}
      </Text>
      {props.right}
    </View>
  );
}

export function Page(props: { title: string; right?: JSX.Element; children?: JSX.Element; testID?: string }) {
  return (
    <NavPage
      title={props.title}
      testID={props.testID}
      header={<DesktopHeader title={props.title} right={props.right} />}
      headerRight={props.right}
      // The system header on iOS and Android takes the theme's colours, not
      // the platform's, and the status bar's icons stay readable on it.
      headerClass="bg-background text-foreground tint-primary"
      statusBar={{ foreground: colorScheme() === "dark" ? "light" : "dark" }}
    >
      <View class="flex-1 bg-background">{props.children}</View>
    </NavPage>
  );
}

export function Section(props: { title: string; children?: JSX.Element; right?: JSX.Element; inset?: boolean }) {
  return (
    <View class="gap-2">
      <View class={props.inset ? "flex-row items-center justify-between px-4" : "flex-row items-center justify-between px-1"}>
        <Text role="header" class="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
          {props.title}
        </Text>
        {props.right}
      </View>
      {props.children}
    </View>
  );
}

export function Card(props: { children?: JSX.Element; class?: string }) {
  return <View class={`gap-2 rounded-xl border border-border bg-card p-4 ${props.class ?? ""}`}>{props.children}</View>;
}

type Kind = "primary" | "outline" | "plain";

const BUTTON: Record<Kind, string> = {
  primary: "items-center rounded-lg bg-primary px-4 py-2.5 active:opacity-70 disabled:opacity-40",
  outline: "items-center rounded-lg border border-border px-4 py-2.5 active:bg-muted disabled:opacity-40",
  plain: "items-center px-2 py-1.5 active:opacity-60 disabled:opacity-40",
};
const LABEL: Record<Kind, string> = {
  primary: "font-medium text-primary-foreground",
  outline: "font-medium text-foreground",
  plain: "text-primary",
};

export function Btn(props: {
  label: string;
  onPress: () => void;
  kind?: Kind;
  disabled?: boolean;
  busy?: boolean;
  class?: string;
  accessibilityLabel?: string;
}) {
  const kind = () => props.kind ?? "outline";
  return (
    <Button
      onPress={props.onPress}
      disabled={props.disabled || props.busy}
      busy={props.busy}
      accessibilityLabel={props.accessibilityLabel}
      class={`${BUTTON[kind()]} ${props.class ?? ""}`}
    >
      <Text class={LABEL[kind()]}>{props.busy ? "…" : props.label}</Text>
    </Button>
  );
}

/** A problem, marked by a glyph and its words. */
export function Problem(props: { message: string | null | undefined }) {
  return (
    <If when={props.message}>
      <View class="flex-row gap-2 rounded-lg bg-muted px-3 py-2">
        <Text class="text-foreground">⚠</Text>
        <Text class="flex-1 text-foreground">{props.message ?? ""}</Text>
      </View>
    </If>
  );
}

export function Muted(props: { children?: JSX.Element; class?: string }) {
  return <Text class={`text-sm text-muted-foreground ${props.class ?? ""}`}>{props.children}</Text>;
}

/** One choice of a set: a ✓ and a filled row mark the chosen one, not colour alone. */
export function Choice(props: { label: string; selected: boolean; onPress: () => void; class?: string }) {
  return (
    <Button
      onPress={props.onPress}
      role="radio"
      accessibilityState={{ checked: props.selected }}
      accessibilityLabel={props.label}
      class={`flex-row items-center gap-2 rounded-lg px-3 py-2.5 active:opacity-70 ${
        props.selected ? "bg-primary" : "active:bg-muted"
      } ${props.class ?? ""}`}
    >
      <Text class={props.selected ? "w-4 font-semibold text-primary-foreground" : "w-4 text-muted-foreground"}>
        {props.selected ? "✓" : ""}
      </Text>
      <Text class={props.selected ? "font-medium text-primary-foreground" : "text-foreground"}>{props.label}</Text>
    </Button>
  );
}
