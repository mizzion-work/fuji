// Fuji on the phone: pair with Fuji on a computer, then answer agents and
// review their worktrees from anywhere. The shell: pairing or the stack.
import { mount, View } from "nsh";
import { NavStack } from "nsh/base";
import { Window } from "nsh/desktop";
import { nav } from "./src/nav";
import { FileDiffPage } from "./src/pages/FileDiff";
import { FilesPage } from "./src/pages/Files";
import { Inbox } from "./src/pages/Inbox";
import { ItemPage } from "./src/pages/Item";
import { LinePage } from "./src/pages/Line";
import { PairScreen } from "./src/pages/Pair";
import { SettingsPage } from "./src/pages/Settings";
import { loadPushSettings, setupPush } from "./src/push";
import { TerminalPage, TerminalsPage } from "./src/pages/Terminals";
import { computer, refresh, start } from "./src/store";
import { loadTheme } from "./src/theme";

function Main() {
  // Push, once paired: a press opens the inbox, fresh.
  void loadPushSettings().then(() =>
    setupPush(() => {
      nav.popToRoot();
      void refresh();
    }),
  );
  return (
    <NavStack state={nav} class="flex-1">
      {(route) => {
        switch (route.name) {
          case "inbox":
            return <Inbox />;
          case "item":
            return <ItemPage repo={route.repo} itemKey={route.key} />;
          case "files":
            return <FilesPage repo={route.repo} itemKey={route.key} />;
          case "file":
            return <FileDiffPage repo={route.repo} itemKey={route.key} path={route.path} />;
          case "line":
            return (
              <LinePage
                repo={route.repo}
                itemKey={route.key}
                path={route.path}
                side={route.side}
                line={route.line}
                code={route.code}
                head={route.head}
              />
            );
          case "terminals":
            return <TerminalsPage />;
          case "terminal":
            return <TerminalPage id={route.id} title={route.title} />;
          case "settings":
            return <SettingsPage />;
        }
      }}
    </NavStack>
  );
}

function App() {
  return (
    <View class="flex-1 bg-background">
      <If when={computer()} else={<PairScreen />}>
        <Main />
      </If>
    </View>
  );
}

// Read the pairing once, outside any component: a component's body re-runs
// when the signals it reads change.
start();
void loadTheme();
mount(() => <Window id="main">{App}</Window>);
