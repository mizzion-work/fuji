#!/bin/bash
# shot.sh OUT.png REPO [THEME light|dark] [steps...]
# Steps: key:<xdotool key>  type:<text>  click:<x>,<y>  rclick:<x>,<y>  sleep:<s>  shot:<file.png>
# Starts fuji under Xvfb (software Vulkan), window 1600x1000, runs the steps, screenshots.
OUT=$1; REPO=$2; THEME=${3:-light}; shift 3
BIN=${FUJI_BIN:-/tmp/target-main/debug/fuji}
CFG=$(mktemp -d); mkdir -p $CFG/fuji
# Fonts: Inter + Cascadia Mono (apt: fonts-inter fonts-cascadia-code; no code
# ligatures, so -> stays ->), close to
# what macOS shows; Linux's default DejaVu looks rough on the website.
UI_FONT=${FUJI_UI_FONT:-Inter}; CODE_FONT=${FUJI_CODE_FONT:-Cascadia Mono}
# Theme names for light / dark mode (Settings ▸ General); empty = Fuji's.
LIGHT_THEME=${FUJI_LIGHT_THEME:-}; DARK_THEME=${FUJI_DARK_THEME:-}
# FUJI_TERMINAL_JSON=file: start with that terminal.json (agents, commit_agents).
# The in-app tour starts on its own once; FUJI_TOUR_SEEN=false shows it.
TOUR_SEEN=${FUJI_TOUR_SEEN:-true}
[ -n "$FUJI_TERMINAL_JSON" ] && cp "$FUJI_TERMINAL_JSON" $CFG/fuji/terminal.json
printf '{"tour_seen":%s,"open_repos":["%s"],"active_tab":0,"theme":"%s","window":{"x":0,"y":0,"width":1600,"height":1000},"ui":{"general":{"ui_font":"%s","code_font":"%s","light_theme":"%s","dark_theme":"%s"}}}' "$TOUR_SEEN" "$REPO" "$THEME" "$UI_FONT" "$CODE_FONT" "$LIGHT_THEME" "$DARK_THEME" > $CFG/fuji/state.json
cat > $CFG/run.sh <<INNER
export XDG_CONFIG_HOME=$CFG WGPU_BACKEND=vulkan
$BIN "$REPO" > $CFG/log 2>&1 &
P=\$!
sleep 8
W=\$(xdotool search --onlyvisible --pid \$P | tail -1)
[ -n "\$W" ] && xdotool windowmove \$W 0 0 windowsize \$W 1600 1000 && xdotool windowactivate --sync \$W 2>/dev/null; xdotool windowfocus \$W 2>/dev/null
sleep 2
for s in "\$@"; do
  case "\$s" in
    key:*) xdotool key --clearmodifiers "\${s#key:}";;
    type:*) xdotool type --delay 40 "\${s#type:}";;
    click:*) xy=\${s#click:}; xdotool mousemove \${xy%,*} \${xy#*,} click 1;;
    rclick:*) xy=\${s#rclick:}; xdotool mousemove \${xy%,*} \${xy#*,} click 3;;
    sleep:*) sleep \${s#sleep:};;
    shot:*) import -window root "\${s#shot:}";;
  esac
  sleep 0.6
done
sleep 1
import -window root "$OUT"
kill \$P
INNER
xvfb-run -a -s "-screen 0 1600x1000x24" bash $CFG/run.sh "$@"
tail -5 $CFG/log | grep -iE "panic|error" ; rm -rf $CFG
