#!/usr/bin/env python3
"""Writes the built-in theme files in crates/app/assets/themes/ from the
palettes below (one JSON theme set per file, the same format as
assets/fuji-theme.json and the user themes folder).

Each palette's colours are the ones its authors publish; a few chrome
surfaces are blends of two palette colours where the palette has no shade
for them. Syntax colours never use a palette's red or green, so nothing in
the editor hinges on red vs green (red-green colour blindness); the
palette's red and green stay in `base.red`/`base.green` and the danger /
success colours, where text or an icon always comes with them.

Run: `python3 tools/make-themes.py` (no dependencies). Gruvbox is
hand-written (assets/themes/gruvbox.json) and not touched here.
"""
import json
from pathlib import Path

OUT = Path(__file__).resolve().parent.parent / "crates/app/assets/themes"


def rgb(h):
    h = h.lstrip("#")
    return [int(h[i : i + 2], 16) for i in (0, 2, 4)]


def hexc(c):
    return "#" + "".join(f"{max(0, min(255, round(v))):02x}" for v in c)


def mix(a, b, t):
    """`a` moved towards `b` by `t` (0..1)."""
    a, b = rgb(a), rgb(b)
    return hexc([x + (y - x) * t for x, y in zip(a, b)])


def alpha(c, a):
    return c.lower() + f"{round(a * 255):02x}"


def theme(p):
    """A gpui-component theme from palette `p`."""
    dark = p["mode"] == "dark"
    bg, side, chrome = p["bg"], p["side"], p["chrome"]
    raised, hover, active = p["raised"], p["hover"], p["active"]
    border, inp = p["border"], p["input"]
    fg, muted, faint = p["fg"], p["muted"], p["faint"]
    acc, acc_fg = p["accent"], p["accent_fg"]
    link = p["link"]
    sel = p.get("selection", alpha(acc if not dark else link, 0.32))
    lift = "#ffffff" if dark else "#000000"
    colors = {
        "accent.background": raised,
        "accent.foreground": fg,
        "accordion.background": bg,
        "background": bg,
        "border": border,
        "group_box.background": raised if not dark else mix(bg, raised, 0.5),
        "group_box.foreground": fg,
        "caret": p.get("caret", fg),
        "chart.1": p["blue"],
        "chart.2": p["cyan"],
        "chart.3": p["yellow"],
        "chart.4": p["orange"],
        "chart.5": p["magenta"],
        "chart.bullish": p["blue"],
        "chart.bearish": p["orange"],
        "chart.grid": alpha(border, 0.6),
        "danger.background": p["red"],
        "danger.foreground": p.get("on_color", bg if dark else "#ffffff"),
        "description_list.label.background": raised,
        "description_list.label.foreground": fg,
        "drag.border": link,
        "drop_target.background": alpha(link, 0.15),
        "foreground": fg,
        "info.background": p["blue"],
        "info.foreground": p.get("on_color", bg if dark else "#ffffff"),
        "input.border": inp,
        "link": link,
        "link.active": p.get("link_hover", link),
        "link.hover": p.get("link_hover", link),
        "list.background": bg,
        "list.active.background": alpha(link, 0.22),
        "list.active.border": link,
        "list.even.background": mix(bg, lift, 0.015),
        "list.head.background": raised,
        "list.hover.background": hover,
        "list.highlight.foreground": p.get("highlight", link),
        "muted.background": raised,
        "muted.foreground": muted,
        "popover.background": p.get("popover", raised if dark else bg),
        "popover.foreground": fg,
        "primary.background": acc,
        "primary.active.background": mix(acc, "#000000", 0.12),
        "primary.foreground": acc_fg,
        "primary.hover.background": mix(acc, lift if dark else "#ffffff", 0.1),
        "progress.bar.background": link,
        "ring": link,
        "scrollbar.background": alpha(bg, 0),
        "scrollbar.thumb.background": alpha(active, 0.9),
        "scrollbar.thumb.hover.background": mix(active, fg, 0.15),
        "secondary.background": raised,
        "secondary.active.background": active,
        "secondary.foreground": fg,
        "secondary.hover.background": hover,
        "selection.background": sel,
        "sidebar.background": side,
        "sidebar.accent.background": hover,
        "sidebar.accent.foreground": fg,
        "sidebar.border": border,
        "sidebar.foreground": p.get("side_fg", fg),
        "sidebar.primary.background": acc,
        "sidebar.primary.foreground": acc_fg,
        "skeleton.background": raised,
        "slider.background": link,
        "slider.thumb.background": bg,
        "success.background": p["green"],
        "success.foreground": p.get("on_color", bg if dark else "#ffffff"),
        "switch.background": active,
        "tab.background": "#00000000",
        "tab.active.background": bg,
        "tab.active.foreground": fg,
        "tab_bar.background": chrome,
        "tab_bar.segmented.background": raised,
        "tab.foreground": muted,
        "table.background": bg,
        "table.active.background": alpha(link, 0.22),
        "table.active.border": link,
        "table.even.background": mix(bg, lift, 0.015),
        "table.head.background": raised,
        "table.head.foreground": muted,
        "table.hover.background": hover,
        "table.row.border": border,
        "title_bar.background": chrome,
        "title_bar.border": border,
        "status_bar.background": p.get("status", side),
        "status_bar.border": border,
        "warning.background": p["yellow"],
        "warning.foreground": p.get("on_color", bg if dark else "#ffffff"),
        "overlay": alpha(p.get("shadow", chrome if dark else "#000000"), 0.36 if dark else 0.2),
        "window.border": inp,
        "base.red": p["red"],
        "base.red.light": p.get("red_light", p["red"]),
        "base.green": p["green"],
        "base.green.light": p.get("green_light", p["green"]),
        "base.blue": p["blue"],
        "base.blue.light": p.get("blue_light", p["blue"]),
        "base.yellow": p["yellow"],
        "base.yellow.light": p.get("yellow_light", p["yellow"]),
        "base.magenta": p["magenta"],
        "base.magenta.light": p.get("magenta_light", p["magenta"]),
        "base.cyan": p["cyan"],
        "base.cyan.light": p.get("cyan_light", p["cyan"]),
    }
    s = p["syntax"]
    ed_bg = p.get("editor_bg", bg)

    def c(key, **extra):
        return {"color": s[key], **extra}

    syntax = {
        "attribute": c("attribute"),
        "boolean": c("number"),
        "comment": c("comment", font_style="italic"),
        "comment.doc": c("comment", font_style="italic"),
        "constant": c("constant" if "constant" in s else "number"),
        "constructor": c("type"),
        "embedded": {"color": fg},
        "emphasis": {"font_style": "italic"},
        "emphasis.strong": {"font_weight": 700},
        "function": c("function"),
        "keyword": c("keyword"),
        "link_text": {"color": link, "font_style": "normal"},
        "link_uri": {"color": s["escape"], "font_style": "italic"},
        "number": c("number"),
        "operator": c("operator"),
        "punctuation": c("punctuation"),
        "string": c("string"),
        "string.escape": c("escape"),
        "string.regex": c("escape"),
        "string.special": c("escape"),
        "string.special.symbol": c("number"),
        "tag": c("tag"),
        "text.literal": c("string"),
        "text.code.span": c("string"),
        "title": c("title", font_weight=700),
        "type": c("type"),
        "property": c("property"),
        "variable": c("variable"),
        "variable.special": c("special"),
    }
    blue, orange, yellow = p.get("created", p["blue"]), p["orange"], p["yellow"]
    highlight = {
        "editor.foreground": p.get("editor_fg", fg),
        "editor.background": ed_bg,
        "editor.active_line.background": p.get("active_line", mix(ed_bg, lift, 0.04)),
        "editor.line_number": faint,
        "editor.active_line_number": p.get("active_line_number", fg),
        "editor.invisible": alpha(faint, 0.6),
        # Git state in the editor: blue / orange / magenta, as in the rest of
        # Fuji, never the palette's green / red.
        "conflict": p["magenta"],
        "created": blue,
        "deleted": orange,
        "modified": yellow,
        "hidden": muted,
        "hint": p["magenta"],
        "predictive": faint,
        "warning": yellow,
        "created.background": alpha(blue, 0.15),
        "deleted.background": alpha(orange, 0.15),
        "modified.background": alpha(yellow, 0.15),
        "error.background": alpha(p["red"], 0.15),
        "error.border": p["red"],
        "info.background": alpha(blue, 0.15),
        "info.border": blue,
        "success.background": alpha(p["green"], 0.15),
        "warning.background": alpha(yellow, 0.15),
        "warning.border": yellow,
        "hint.background": alpha(p["magenta"], 0.15),
        "hint.border": p["magenta"],
        "syntax": syntax,
    }
    return {
        "is_default": False,
        "name": p["name"],
        "mode": p["mode"],
        "colors": colors,
        "highlight": highlight,
    }


# ---------------------------------------------------------------- palettes

# Catppuccin (MIT, Copyright (c) 2021 Catppuccin), catppuccin/palette.
MOCHA = dict(
    rosewater="#f5e0dc", flamingo="#f2cdcd", pink="#f5c2e7", mauve="#cba6f7",
    red="#f38ba8", maroon="#eba0ac", peach="#fab387", yellow="#f9e2af",
    green="#a6e3a1", teal="#94e2d5", sky="#89dceb", sapphire="#74c7ec",
    blue="#89b4fa", lavender="#b4befe", text="#cdd6f4", subtext1="#bac2de",
    subtext0="#a6adc8", overlay2="#9399b2", overlay1="#7f849c",
    overlay0="#6c7086", surface2="#585b70", surface1="#45475a",
    surface0="#313244", base="#1e1e2e", mantle="#181825", crust="#11111b",
)
LATTE = dict(
    rosewater="#dc8a78", flamingo="#dd7878", pink="#ea76cb", mauve="#8839ef",
    red="#d20f39", maroon="#e64553", peach="#fe640b", yellow="#df8e1d",
    green="#40a02b", teal="#179299", sky="#04a5e5", sapphire="#209fb5",
    blue="#1e66f5", lavender="#7287fd", text="#4c4f69", subtext1="#5c5f77",
    subtext0="#6c6f85", overlay2="#7c7f93", overlay1="#8c8fa1",
    overlay0="#9ca0b0", surface2="#acb0be", surface1="#bcc0cc",
    surface0="#ccd0da", base="#eff1f5", mantle="#e6e9ef", crust="#dce0e8",
)


def catppuccin(name, mode, k):
    dark = mode == "dark"
    return dict(
        file="catppuccin", name=name, mode=mode,
        bg=k["base"], side=k["mantle"], chrome=k["crust"],
        raised=k["surface0"] if dark else mix(k["base"], k["surface0"], 0.5),
        hover=k["surface0"] if not dark else mix(k["surface0"], k["surface1"], 0.5),
        active=k["surface1"],
        border=k["surface0"], input=k["surface1"],
        fg=k["text"], side_fg=k["subtext1"], muted=k["subtext0"],
        faint=k["overlay1"] if dark else k["overlay0"],
        accent=k["mauve"], accent_fg=k["crust"] if dark else k["base"],
        link=k["blue"], link_hover=k["sapphire"], highlight=k["mauve"],
        caret=k["rosewater"],
        red=k["red"], orange=k["peach"], yellow=k["yellow"], green=k["green"],
        blue=k["blue"], magenta=k["pink"], cyan=k["teal"],
        on_color=k["crust"] if dark else k["base"],
        active_line_number=k["lavender"],
        syntax=dict(
            keyword=k["mauve"], function=k["blue"], type=k["yellow"],
            string=k["teal"], number=k["peach"], escape=k["pink"],
            comment=k["overlay2"], tag=k["blue"], attribute=k["yellow"],
            property=k["lavender"], punctuation=k["overlay2"],
            operator=k["sky"], variable=k["text"], special=k["pink"],
            title=k["blue"],
        ),
    )


# Dracula (MIT, Copyright (c) 2023 Dracula Theme), dracula/visual-studio-code.
DRACULA = dict(
    file="dracula", name="Dracula", mode="dark",
    bg="#282a36", side="#21222c", chrome="#191a21",
    raised="#343746", hover="#44475a", active="#424450",
    border="#191a21", input="#44475a",
    fg="#f8f8f2", muted="#a0a7c6", faint="#6272a4",
    accent="#bd93f9", accent_fg="#282a36",
    link="#8be9fd", highlight="#ff79c6",
    red="#ff5555", red_light="#ff6e6e", orange="#ffb86c", yellow="#f1fa8c",
    green="#50fa7b", green_light="#69ff94", blue="#bd93f9", blue_light="#d6acff",
    magenta="#ff79c6", magenta_light="#ff92df", cyan="#8be9fd",
    cyan_light="#a4ffff",
    selection="#44475a", active_line="#44475a75", created="#8be9fd",
    syntax=dict(
        keyword="#ff79c6", function="#ffb86c", type="#8be9fd",
        string="#f1fa8c", number="#bd93f9", escape="#ff79c6",
        comment="#6272a4", tag="#ff79c6", attribute="#8be9fd",
        property="#f8f8f2", punctuation="#f8f8f2", operator="#ff79c6",
        variable="#f8f8f2", special="#bd93f9", title="#bd93f9",
    ),
)

# Nord (MIT, Copyright (c) 2016-present Sven Greb), nordtheme/nord.
N = {i: c for i, c in enumerate([
    "#2e3440", "#3b4252", "#434c5e", "#4c566a", "#d8dee9", "#e5e9f0",
    "#eceff4", "#8fbcbb", "#88c0d0", "#81a1c1", "#5e81ac", "#bf616a",
    "#d08770", "#ebcb8b", "#a3be8c", "#b48ead"])}
NORD = dict(
    file="nord", name="Nord", mode="dark",
    # Nord's own UI ports use nord0 for every surface; the sidebar and
    # bars here step down a little so panes read as separate.
    bg=N[0], side=mix(N[0], "#000000", 0.12), chrome=mix(N[0], "#000000", 0.18),
    raised=N[1], hover=N[2], active=N[3], border=N[1], input=N[2],
    fg=N[4], side_fg=N[4], muted=mix(N[4], N[3], 0.35), faint=N[3],
    accent=N[8], accent_fg=N[0], link=N[8], link_hover=N[7], highlight=N[13],
    red=N[11], orange=N[12], yellow=N[13], green=N[14], blue=N[9],
    magenta=N[15], cyan=N[7], selection=alpha(N[2], 0.8),
    syntax=dict(
        keyword=N[9], function=N[8], type=N[7], string=N[13], number=N[15],
        escape=N[12], comment="#616e88", tag=N[9], attribute=N[7],
        property=N[4], punctuation=N[6], operator=N[9], variable=N[4],
        special=N[9], title=N[8],
    ),
)

# Tokyo Night (MIT, Copyright (c) 2018-present Enkia),
# enkia/tokyo-night-vscode-theme.
TOKYO = dict(
    file="tokyo-night", name="Tokyo Night", mode="dark",
    bg="#1a1b26", side="#16161e", chrome="#16161e",
    raised="#1f2335", hover="#292e42", active="#414868",
    border="#101014", input="#292e42",
    fg="#a9b1d6", side_fg="#a9b1d6", muted="#787c99", faint="#3b4261",
    accent="#3d59a1", accent_fg="#ffffff",
    link="#7aa2f7", link_hover="#7dcfff", highlight="#7aa2f7",
    red="#f7768e", orange="#ff9e64", yellow="#e0af68", green="#9ece6a",
    blue="#7aa2f7", magenta="#bb9af7", cyan="#7dcfff",
    selection="#515c7e4d", active_line="#1e202e", active_line_number="#787c99",
    syntax=dict(
        keyword="#bb9af7", function="#7aa2f7", type="#0db9d7",
        string="#e0af68", number="#ff9e64", escape="#89ddff",
        comment="#565f89", tag="#7dcfff", attribute="#bb9af7",
        property="#73daca", punctuation="#9abdf5", operator="#89ddff",
        variable="#c0caf5", special="#ff9e64", title="#7aa2f7",
    ),
)

# One Dark (MIT, Copyright (c) 2016 GitHub Inc.), Atom's one-dark-ui and
# one-dark-syntax.
ONE_DARK = dict(
    file="one-dark", name="One Dark", mode="dark",
    bg="#282c34", side="#21252b", chrome="#21252b",
    raised="#2c313a", hover="#2c313a", active="#3e4451",
    border="#181a1f", input="#3e4451",
    fg="#abb2bf", side_fg="#9da5b4", muted="#7f848e", faint="#495162",
    accent="#4d78cc", accent_fg="#ffffff",
    link="#61afef", highlight="#61afef",
    red="#e06c75", orange="#d19a66", yellow="#e5c07b", green="#98c379",
    blue="#61afef", magenta="#c678dd", cyan="#56b6c2",
    selection="#3e4451", active_line="#2c313c",
    syntax=dict(
        keyword="#c678dd", function="#61afef", type="#e5c07b",
        string="#56b6c2", number="#d19a66", escape="#56b6c2",
        comment="#5c6370", tag="#e5c07b", attribute="#d19a66",
        property="#abb2bf", punctuation="#abb2bf", operator="#c678dd",
        variable="#abb2bf", special="#c678dd", title="#61afef",
    ),
)

# Solarized (MIT, Copyright (c) 2011 Ethan Schoonover), altercation/solarized.
SOL = dict(
    base03="#002b36", base02="#073642", base01="#586e75", base00="#657b83",
    base0="#839496", base1="#93a1a1", base2="#eee8d5", base3="#fdf6e3",
    yellow="#b58900", orange="#cb4b16", red="#dc322f", magenta="#d33682",
    violet="#6c71c4", blue="#268bd2", cyan="#2aa198", green="#859900",
)
SOL_SYNTAX = dict(
    keyword=SOL["violet"], function=SOL["blue"], type=SOL["yellow"],
    string=SOL["cyan"], number=SOL["magenta"], escape=SOL["orange"],
    tag=SOL["blue"], attribute=SOL["yellow"], special=SOL["magenta"],
    title=SOL["orange"],
)
SOLARIZED_DARK = dict(
    file="solarized", name="Solarized Dark", mode="dark",
    bg=SOL["base03"], side="#00212b", chrome="#00212b",
    raised=SOL["base02"], hover=mix(SOL["base02"], SOL["base01"], 0.25),
    active=mix(SOL["base02"], SOL["base01"], 0.5),
    border=SOL["base02"], input=mix(SOL["base02"], SOL["base01"], 0.5),
    fg=SOL["base0"], side_fg=SOL["base0"], muted=SOL["base00"],
    faint=SOL["base01"], accent=SOL["blue"], accent_fg=SOL["base3"],
    link=SOL["blue"], link_hover=SOL["cyan"], highlight=SOL["yellow"],
    red=SOL["red"], orange=SOL["orange"], yellow=SOL["yellow"],
    green=SOL["green"], blue=SOL["blue"], magenta=SOL["magenta"],
    cyan=SOL["cyan"], selection="#274642", active_line_number=SOL["base1"],
    on_color=SOL["base3"],
    syntax=dict(SOL_SYNTAX, comment=SOL["base01"], property=SOL["base0"],
                punctuation=SOL["base0"], operator=SOL["base0"],
                variable=SOL["base0"]),
)
SOLARIZED_LIGHT = dict(
    file="solarized", name="Solarized Light", mode="light",
    # Body text is base01 (Solarized's emphasised grey) instead of base00,
    # so it keeps a 4.5:1 contrast on base3.
    bg=SOL["base3"], side=SOL["base2"], chrome=SOL["base2"],
    raised=SOL["base2"], hover=mix(SOL["base2"], SOL["base1"], 0.25),
    active=mix(SOL["base2"], SOL["base1"], 0.45),
    border=mix(SOL["base2"], SOL["base1"], 0.3), input=mix(SOL["base2"], SOL["base1"], 0.5),
    fg=SOL["base01"], side_fg=SOL["base01"], muted=SOL["base00"],
    faint=SOL["base1"], accent=SOL["blue"], accent_fg=SOL["base3"],
    link=SOL["blue"], link_hover=SOL["cyan"], highlight=SOL["orange"],
    red=SOL["red"], orange=SOL["orange"], yellow=SOL["yellow"],
    green=SOL["green"], blue=SOL["blue"], magenta=SOL["magenta"],
    cyan=SOL["cyan"], selection=alpha(SOL["base1"], 0.35),
    active_line_number=SOL["base01"], on_color=SOL["base3"],
    syntax=dict(SOL_SYNTAX, comment=SOL["base1"], property=SOL["base01"],
                punctuation=SOL["base00"], operator=SOL["base00"],
                variable=SOL["base01"]),
)

# Rosé Pine Dawn (MIT, Copyright (c) 2023 Rosé Pine), rose-pine/palette.
RP = dict(
    base="#faf4ed", surface="#fffaf3", overlay="#f2e9e1", muted="#9893a5",
    subtle="#797593", text="#464261", love="#b4637a", gold="#ea9d34",
    rose="#d7827e", pine="#286983", foam="#56949f", iris="#907aa9",
    hl_low="#f4ede8", hl_med="#dfdad9", hl_high="#cecacd",
)
ROSE_PINE_DAWN = dict(
    file="rose-pine-dawn", name="Rosé Pine Dawn", mode="light",
    bg=RP["base"], side=RP["surface"], chrome=RP["overlay"],
    raised=RP["overlay"], hover=RP["hl_low"], active=RP["hl_med"],
    border=RP["hl_med"], input=RP["hl_high"],
    fg=RP["text"], side_fg=RP["text"], muted=RP["subtle"], faint=RP["muted"],
    # Rosé Pine's buttons are rose; pine keeps white text readable on it.
    accent=RP["pine"], accent_fg=RP["base"], popover=RP["surface"],
    link=RP["iris"], link_hover=RP["pine"], highlight=RP["rose"],
    caret=RP["rose"],
    # Rosé Pine has no green: success is a pine-foam blend.
    red=RP["love"], orange=RP["rose"], yellow=RP["gold"],
    green=mix(RP["pine"], RP["foam"], 0.5),
    blue=RP["pine"], magenta=RP["iris"], cyan=RP["foam"],
    selection=alpha("#6e6a86", 0.16), on_color=RP["base"],
    active_line=alpha("#6e6a86", 0.05),
    syntax=dict(
        keyword=RP["pine"], function=RP["rose"], type=RP["foam"],
        string=RP["gold"], number=RP["gold"], escape=RP["pine"],
        comment=RP["muted"], tag=RP["foam"], attribute=RP["iris"],
        property=RP["foam"], punctuation=RP["subtle"], operator=RP["subtle"],
        variable=RP["text"], special=RP["iris"], title=RP["pine"],
    ),
)

# GitHub Light (MIT, Copyright (c) 2020 Primer), primer/github-vscode-theme.
# Syntax colours follow GitHub Light Colorblind (keywords orange, tags blue).
GITHUB_LIGHT = dict(
    file="github-light", name="GitHub Light", mode="light",
    bg="#ffffff", side="#f6f8fa", chrome="#f6f8fa",
    raised="#f6f8fa", hover="#eff2f5", active="#e6eaef",
    border="#d1d9e0", input="#d1d9e0",
    fg="#1f2328", side_fg="#1f2328", muted="#59636e", faint="#8c959f",
    accent="#0969da", accent_fg="#ffffff",
    link="#0969da", highlight="#0969da",
    red="#d1242f", orange="#bc4c00", yellow="#9a6700", green="#1a7f37",
    blue="#0969da", magenta="#8250df", cyan="#1b7c83",
    selection=alpha("#0969da", 0.2), active_line="#eaeef280",
    syntax=dict(
        keyword="#b35900", function="#8250df", type="#953800",
        string="#0a3069", number="#0550ae", escape="#0550ae",
        comment="#59636e", tag="#0550ae", attribute="#0550ae",
        property="#0550ae", punctuation="#1f2328", operator="#1f2328",
        variable="#1f2328", special="#8250df", title="#0550ae",
    ),
)

FILES = {
    "catppuccin": dict(
        name="Catppuccin",
        author="Fuji, palette from Catppuccin (MIT, Copyright (c) 2021 Catppuccin)",
        url="https://github.com/catppuccin/catppuccin",
        themes=[catppuccin("Catppuccin Latte", "light", LATTE),
                catppuccin("Catppuccin Mocha", "dark", MOCHA)],
    ),
    "dracula": dict(
        name="Dracula",
        author="Fuji, palette from Dracula (MIT, Copyright (c) 2023 Dracula Theme)",
        url="https://draculatheme.com",
        themes=[DRACULA],
    ),
    "nord": dict(
        name="Nord",
        author="Fuji, palette from Nord (MIT, Copyright (c) 2016-present Sven Greb)",
        url="https://www.nordtheme.com",
        themes=[NORD],
    ),
    "tokyo-night": dict(
        name="Tokyo Night",
        author="Fuji, palette from Tokyo Night (MIT, Copyright (c) 2018-present Enkia)",
        url="https://github.com/enkia/tokyo-night-vscode-theme",
        themes=[TOKYO],
    ),
    "one-dark": dict(
        name="One Dark",
        author="Fuji, palette from Atom One Dark (MIT, Copyright (c) 2016 GitHub Inc.)",
        url="https://github.com/atom/atom/tree/master/packages/one-dark-syntax",
        themes=[ONE_DARK],
    ),
    "solarized": dict(
        name="Solarized",
        author="Fuji, palette from Solarized (MIT, Copyright (c) 2011 Ethan Schoonover)",
        url="https://ethanschoonover.com/solarized/",
        themes=[SOLARIZED_LIGHT, SOLARIZED_DARK],
    ),
    "rose-pine-dawn": dict(
        name="Rosé Pine Dawn",
        author="Fuji, palette from Rosé Pine (MIT, Copyright (c) 2023 Rosé Pine)",
        url="https://rosepinetheme.com",
        themes=[ROSE_PINE_DAWN],
    ),
    "github-light": dict(
        name="GitHub Light",
        author="Fuji, palette from GitHub's VS Code theme (MIT, Copyright (c) 2020 Primer)",
        url="https://github.com/primer/github-vscode-theme",
        themes=[GITHUB_LIGHT],
    ),
}


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    for slug, meta in FILES.items():
        doc = {k: v for k, v in meta.items() if k != "themes"}
        doc["themes"] = [theme(t) for t in meta["themes"]]
        path = OUT / f"{slug}.json"
        path.write_text(json.dumps(doc, indent=2, ensure_ascii=False) + "\n")
        print(path.relative_to(OUT.parent.parent.parent.parent))


if __name__ == "__main__":
    main()
