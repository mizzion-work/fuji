// Pairing: scan the QR code Fuji shows on the computer, or paste its code.
import { platform, Scroll, signal, Text, View } from "nsh";
import { Input } from "nsh/base";
import { Camera } from "nsh-extra";
import { writeFile } from "fs/promises";
import { decodeQr, messageOf, pair } from "../link";
import { paired } from "../store";
import { Btn, Muted, Problem } from "../ui";

/** A name Fuji lists this phone by; the person can change it before pairing. */
export function defaultDeviceName(): string {
  if (platform.os === "ios") return platform.idiom === "pad" ? "iPad" : "iPhone";
  if (platform.os === "android") return "Android phone";
  return "Phone";
}

export function PairScreen() {
  const code = signal("");
  const device = signal(defaultDeviceName());
  const busy = signal<"scan" | "pair" | null>(null);
  const error = signal<string | null>(null);

  const pairWith = async (c: string) => {
    if (!c.trim()) return;
    busy.set("pair");
    error.set(null);
    try {
      const name = await pair(c.trim(), device().trim() || defaultDeviceName());
      paired(name);
    } catch (e) {
      error.set(messageOf(e));
    } finally {
      busy.set(null);
    }
  };

  const scan = async () => {
    error.set(null);
    let found: string | null = null;
    busy.set("scan");
    try {
      if (!(await Camera.available())) {
        error.set("There's no camera to use here. Paste the code instead.");
        return;
      }
      const photo = await Camera.takePhoto({ maxDimension: 2048 });
      if (!photo) return;
      const dir = process.cacheDir ?? process.dataDir;
      if (!dir) throw new Error("This device has no folder to keep the photo in.");
      const path = `${dir}/pairing-photo.jpg`;
      await writeFile(path, new Uint8Array(await photo.file.arrayBuffer()));
      found = await decodeQr(path);
      code.set(found);
    } catch (e) {
      const m = messageOf(e);
      error.set(m.includes("EACCES") ? "The app may not use the camera. Allow it in Settings, or paste the code." : m);
    } finally {
      busy.set(null);
    }
    if (found) await pairWith(found);
  };

  return (
    <Scroll class="flex-1 bg-background" keyboardDismissMode="interactive">
      <View class="gap-6 px-6 pb-[env(safe-area-inset-bottom)] pt-[calc(env(safe-area-inset-top)+32px)]">
        <View class="gap-2">
          <Text role="header" class="text-3xl font-bold text-foreground">
            Fuji
          </Text>
          <Text class="text-lg text-foreground">Pair this phone with Fuji on your computer.</Text>
          <Muted>
            On the computer, open Fuji and choose to pair a phone. It shows a QR code, and the same code as text to
            paste. The code works once.
          </Muted>
        </View>

        <View class="gap-2">
          <Text class="text-sm font-medium text-foreground">This phone's name in Fuji</Text>
          <Input
            value={device()}
            onChange={({ value }) => device.set(value)}
            placeholder="Phone name"
            maxLength={60}
            class="rounded-lg border border-input px-3 py-2.5 text-foreground"
          />
        </View>

        <Btn
          kind="primary"
          label="Scan the QR code"
          busy={busy() === "scan"}
          disabled={busy() !== null}
          onPress={() => void scan()}
        />

        <View class="flex-row items-center gap-3">
          <View class="h-px flex-1 bg-border" />
          <Muted>or paste the code</Muted>
          <View class="h-px flex-1 bg-border" />
        </View>

        <View class="gap-2">
          <Input
            testID="pair-code"
            value={code()}
            onChange={({ value }) => code.set(value)}
            onSubmit={() => void pairWith(code())}
            placeholder="FUJI1…"
            autoCapitalize="characters"
            autoCorrect={false}
            multiline
            class="min-h-20 rounded-lg border border-input px-3 py-2.5 font-mono text-sm text-foreground"
          />
          <Btn
            label="Pair"
            busy={busy() === "pair"}
            disabled={!code().trim() || busy() !== null}
            onPress={() => void pairWith(code())}
          />
        </View>

        <Problem message={error()} />

        <Muted>
          The phone talks to the computer end-to-end encrypted, directly or through a relay that only sees encrypted
          bytes. Merging and landing stay on the computer.
        </Muted>
      </View>
    </Scroll>
  );
}
