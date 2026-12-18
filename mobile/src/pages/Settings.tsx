// Settings: the paired computer, the look, notifications, the push relay, forgetting.
import { Notifications, Scroll, signal, Text, View } from "nsh";
import { AlertDialog, Input } from "nsh/base";
import { forget, messageOf } from "../link";
import { nav } from "../nav";
import { PLACEHOLDER_RELAY, pushStatus, relayUrl, setRelay } from "../push";
import { computer, online, unpaired } from "../store";
import {
  appearance,
  type Appearance,
  darkTheme,
  darkThemes,
  lightTheme,
  lightThemes,
  pickTheme,
  setAppearance,
} from "../theme";
import { Btn, Card, Choice, Muted, Page, Problem, Section } from "../ui";

const APPEARANCES: readonly { id: Appearance; label: string }[] = [
  { id: "system", label: "System" },
  { id: "light", label: "Light" },
  { id: "dark", label: "Dark" },
];

export function SettingsPage() {
  const relayDraft = signal(relayUrl());
  const relayError = signal<string | null>(null);
  const notif = signal<string>("…");
  const busy = signal(false);
  const error = signal<string | null>(null);

  const readPermission = async () => {
    try {
      notif.set(await Notifications.permission());
    } catch {
      notif.set("unavailable");
    }
  };
  void readPermission();

  const notifText = () =>
    ({
      granted: "On: the phone notifies you while the app runs.",
      denied: "Off: turn them on for Fuji in the system's Settings.",
      default: "Not asked yet.",
      unavailable: "Not available here.",
    })[notif()] ?? "…";

  const saveRelay = async () => {
    relayError.set(await setRelay(relayDraft()));
  };

  const confirmForget = async () => {
    const { action } = await AlertDialog.show({
      title: `Forget ${computer() ?? "this computer"}?`,
      description: "The phone stops seeing its worktrees. To use it again, pair with a new code.",
      actions: [
        { id: "cancel", label: "Cancel", role: "cancel" },
        { id: "forget", label: "Forget", role: "destructive" },
      ],
    });
    if (action !== "forget") return;
    busy.set(true);
    error.set(null);
    try {
      const told = await forget();
      nav.popToRoot();
      unpaired();
      if (!told) {
        void AlertDialog.show({
          title: "Forgotten on this phone",
          description: "Fuji couldn't be reached. Remove this phone in Fuji's settings on the computer too.",
          actions: [{ id: "ok", label: "OK", role: "cancel" }],
        });
      }
    } catch (e) {
      error.set(messageOf(e));
    } finally {
      busy.set(false);
    }
  };

  return (
    <Page title="Settings">
      <Scroll class="flex-1" keyboardDismissMode="interactive">
        <View class="gap-6 p-4 pb-[calc(env(safe-area-inset-bottom)+16px)]">
          <Section title="Computer">
            <Card>
              <Text class="text-lg font-medium text-foreground">{computer() ?? "Not paired"}</Text>
              <Muted>
                {online() === "online" ? "● Connected" : online() === "offline" ? "○ Can't reach it now" : "◌ Connecting…"}
              </Muted>
            </Card>
          </Section>

          <Section title="Appearance">
            <Card>
              <Muted>The same themes as Fuji on your computer.</Muted>
              <View class="flex-row gap-2">
                <Each of={APPEARANCES}>
                  {(a) => (
                    <Choice
                      class="flex-1 justify-center"
                      label={a().label}
                      selected={appearance() === a().id}
                      onPress={() => void setAppearance(a().id)}
                    />
                  )}
                </Each>
              </View>
            </Card>
          </Section>

          <Section title="Light theme">
            <Card class="gap-0 p-1">
              <Each of={lightThemes} key={(t) => t.name}>
                {(t) => (
                  <Choice label={t().name} selected={lightTheme() === t().name} onPress={() => void pickTheme("light", t().name)} />
                )}
              </Each>
            </Card>
          </Section>

          <Section title="Dark theme">
            <Card class="gap-0 p-1">
              <Each of={darkThemes} key={(t) => t.name}>
                {(t) => (
                  <Choice label={t().name} selected={darkTheme() === t().name} onPress={() => void pickTheme("dark", t().name)} />
                )}
              </Each>
            </Card>
          </Section>

          <Section title="Notifications">
            <Card>
              <Text class="text-foreground">{notifText()}</Text>
              <If when={notif() === "default"}>
                <Btn
                  label="Turn on notifications"
                  onPress={() => void Notifications.requestPermission().then(readPermission, readPermission)}
                />
              </If>
              <Text class="text-foreground">{pushStatus()}</Text>
            </Card>
          </Section>

          <Section title="Push relay">
            <Card>
              <Muted>
                Fuji pings this phone through a push relay you run, with your own Apple or Firebase keys. Fuji sends it
                only an opaque handle, never what the work is.
              </Muted>
              <Input
                testID="relay"
                value={relayDraft()}
                onChange={({ value }) => relayDraft.set(value)}
                placeholder="https://…"
                keyboardType="url"
                autoCapitalize="none"
                autoCorrect={false}
                class="rounded-lg border border-input px-3 py-2.5 font-mono text-sm text-foreground"
              />
              <If when={relayUrl() === PLACEHOLDER_RELAY}>
                <Muted>◇ This is a placeholder. Change it to your relay's address.</Muted>
              </If>
              <Btn label="Save relay" disabled={relayDraft().trim() === relayUrl()} onPress={() => void saveRelay()} />
              <Problem message={relayError()} />
            </Card>
          </Section>

          <Section title="This phone">
            <Card>
              <Btn label="Forget this computer" busy={busy()} onPress={() => void confirmForget()} />
              <Problem message={error()} />
            </Card>
          </Section>
        </View>
      </Scroll>
    </Page>
  );
}
