#!/bin/sh
# Checks a built widget extension the way macOS will start it (CI's macOS
# job; also handy on a Mac):
#   sh tools/check-widgets.sh <Fuji.app>
# 1. The entry point is _NSExtensionMain and the Swift widget code is kept.
# 2. Started on its own, it doesn't trap (2.3.0 trapped in ExtensionFoundation).
# 3. Installed as /Applications/FujiCheck.app and registered: no FujiWidgets
#    crash report. (chronod only queries extensions signed by a team, so with
#    ad-hoc signing it lists the extension but doesn't start it.)
set -eu
app=${1:?usage: sh tools/check-widgets.sh <Fuji.app>}
appex="$app/Contents/PlugIns/FujiWidgets.appex"
bin="$appex/Contents/MacOS/FujiWidgets"
reports="$HOME/Library/Logs/DiagnosticReports"
crashes() { /bin/ls "$reports" 2>/dev/null | grep -c '^FujiWidgets' || true; }
fail=0

echo "== 1. entry point"
otool -l "$bin" | grep -A3 LC_MAIN
nm -m "$bin" | grep -E '_NSExtensionMain|_main$' || true
if ! nm -u "$bin" | grep -q '_NSExtensionMain'; then
  echo "error: FujiWidgets doesn't use _NSExtensionMain as its entry point" >&2
  fail=1
fi
if ! otool -l "$bin" | grep -q '__swift5_entry'; then
  echo "error: no __swift5_entry section: the @main WidgetBundle was dropped" >&2
  fail=1
fi

echo "== 2. started on its own"
before=$(crashes)
"$bin" > /tmp/fujiwidgets-run.log 2>&1 &
pid=$!
sleep 5
if kill -0 "$pid" 2>/dev/null; then
  echo "still running after 5 s (waiting for a host): fine"
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
else
  st=0
  wait "$pid" || st=$?
  echo "exited with status $st"
  # A real extension bootstraps, then stops with "An XPC Service cannot be
  # run directly" (abort, 134): fine. A trap (133) or any other crash isn't.
  if grep -q 'cannot be run directly' /tmp/fujiwidgets-run.log; then
    echo "bootstrapped and refused to run without a host: fine"
  else
    echo "error: FujiWidgets crashed when started (status $st)" >&2
    fail=1
  fi
fi
cat /tmp/fujiwidgets-run.log || true

echo "== 3. registered and asked for its widgets by chronod"
check="/Applications/FujiCheck.app"
rm -rf "$check"
cp -R "$app" "$check"
lsreg=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
"$lsreg" -f -R -trusted "$check" || true
pluginkit -a "$check/Contents/PlugIns/FujiWidgets.appex" || true
sleep 3
pluginkit -mAvvv -p com.apple.widgetkit-extension | grep -A4 'com.mizzion-work.fuji' || echo "(not listed by pluginkit)"
# chronod queries a newly registered extension by itself; give it time.
killall chronod 2>/dev/null || true
sleep 25
log show --last 2m --style compact --predicate 'process == "chronod" AND eventMessage CONTAINS "fuji"' | tail -25 || true
log show --last 2m --style compact --predicate 'process == "FujiWidgets"' | tail -15 || true
"$lsreg" -u "$check" 2>/dev/null || true
rm -rf "$check"

after=$(crashes)
echo "FujiWidgets crash reports: before $before, after $after"
if [ "$after" -gt "$before" ]; then
  f=$(/bin/ls -t "$reports"/FujiWidgets* | head -1)
  head -60 "$f"
  echo "error: FujiWidgets crashed (see $f)" >&2
  fail=1
fi
exit "$fail"
