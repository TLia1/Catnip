# Themes

Everything on Catnip's menu screen comes from a theme: a folder with a `theme.toml` and the images and fonts it uses. A theme sets a palette, a background, fonts, and a list of widgets placed on the screen. A GRUB-style list and a rEFInd-style icon grid differ in one key, the menu widget's `style`.

- [Using a theme](#using-a-theme)
- [Writing your first theme](#writing-your-first-theme)
- [Previewing without rebooting](#previewing-without-rebooting)
- [The theme folder](#the-theme-folder)
- [Values](#values): colours, gradients, lengths, files, templates
- [`[theme]`](#theme), [`[palette]`](#palette), [`[background]`](#background), [`[fonts]`](#fonts)
- [Widgets](#widgets) and [layout](#layout)
- Widget reference: [`menu`](#menu), [`label`](#label), [`image`](#image), [`rect`](#rect), [`countdown`](#countdown), [`clock`](#clock), [`hints`](#hints), [`details`](#details), [`snapshots`](#snapshots), [`message`](#message)
- [Icons](#icons)
- [Inheritance and overrides](#inheritance-and-overrides)
- [When a theme is broken](#when-a-theme-is-broken)

## Using a theme

Two themes are built into `catnipx64.efi`, so they work with nothing on the ESP:

| Theme | Looks |
| --- | --- |
| `default-list` | The default. A dark gradient, the entries in a centred list, the selected entry's details in a monospace font, key hints at the bottom. |
| `default-grid` | A row of large icons with the title of the selected one underneath, and firmware setup, reboot and shut down as small icons below. |

Their files are in [themes/](../themes/), and `catnipctl install` copies them to the ESP. Other themes go in their own folder, `/EFI/catnip/themes/<name>/`, and `catnip.toml` picks one:

```toml
[display]
theme = "midnight"         # /EFI/catnip/themes/midnight/theme.toml
```

To change a few colours of a theme without copying it, use [`[theme_overrides]`](#inheritance-and-overrides) in `catnip.toml`:

```toml
[theme_overrides]
palette.accent = "#a6e3a1"
```

## Writing your first theme

The easiest start is a theme that `extends` a built-in one and changes only what it needs. Make a folder on the ESP (here `/boot` is the ESP):

```bash
sudo mkdir -p /boot/EFI/catnip/themes/mine
sudo cp ~/Pictures/wallpaper.png /boot/EFI/catnip/themes/mine/
```

Write `/boot/EFI/catnip/themes/mine/theme.toml`:

```toml
[theme]
name = "Mine"
format = 1
extends = "default-grid"   # everything not set here comes from it

[palette]
accent = "#f5c2e7"

[background]
image = "wallpaper.png"    # next to this theme.toml
fit = "cover"
overlay = "$bg/60"         # darken the image for contrast
```

Select it in `catnip.toml` with `display.theme = "mine"`, then check it with `sudo catnipctl check`, which reports every problem with its line, or look at it with `catnip-preview`.

## Previewing without rebooting

`catnip-preview` draws a theme on the desktop with the bootloader's own drawing code, over a sample menu, and redraws it whenever one of the theme's files changes. Build it from the repository:

```bash
cargo run -p catnip-preview -- themes/default-grid
```

| Key | In the preview |
| --- | --- |
| Arrows, Enter, `E`, `L`, `P`, Esc | As in Catnip |
| F5 | Reload |
| F6 | Cycle 1366x768, 1920x1080 and 3840x2160 |
| F7 | Cycle the display scales |

| Option | Does |
| --- | --- |
| `--esp /boot` | Finds themes, fonts and icons on an ESP, as Catnip would |
| `--config FILE` | Reads a `catnip.toml`'s `display.theme` and `[theme_overrides]` |
| `--fixtures FILE` | Replaces the sample menu ([the default one](../crates/catnip-preview/fixtures/default.toml)) |
| `--screenshot out.png --size 3840x2160` | Writes one frame without a window |
| `--handoff MODE` | With `--screenshot`, draws the [handoff frame](#handoff) of `display.handoff = MODE` instead of the menu. `--variable FILE` also writes the 72 bytes of `CatnipHandoff`; for `"firmware"`, `--bgrt FILE` is the firmware's logo, a BMP, `--bgrt-at X,Y` where the firmware put it, and `--firmware-size WxH` the firmware's mode |
| `--check` | Prints the theme's problems |

## The theme folder

```text
/EFI/catnip/themes/midnight/
├── theme.toml
├── background.png
├── fonts/Inter-Regular.ttf
├── fonts/Inter-Bold.ttf
├── icons/arch.png          # optional: replaces the shared icon for "arch"
└── preview.png             # optional
```

The folder name is the theme's name in `display.theme` and `extends`. `theme.toml` must be under 256 KiB. Images can be PNG, QOI or BMP; fonts TrueType (`.ttf`) or PSF bitmap fonts.

## Values

### Colours

| Form | Example |
| --- | --- |
| `#RGB`, `#RRGGBB`, `#RRGGBBAA` | `"#89b4fa"`, `"#181825e0"` (the last two digits are alpha) |
| `transparent` | `"transparent"` |
| A palette colour | `"$accent"` |
| A palette colour at an opacity, in percent | `"$accent/40"` |

### Paints

Where a key takes a *paint* (backgrounds and fills), it takes a colour or a linear gradient between two colours. `angle` is in degrees, from -360 to 360; the default 90 runs from top to bottom.

```toml
background = { linear = ["$bg_top", "$bg"], angle = 90 }
```

### Lengths

| Form | Meaning |
| --- | --- |
| `48` | Logical pixels, multiplied by the display scale |
| `"50%"` | A share of the screen's width or height |
| `"100% - 96"`, `"50% + 20"` | A share, plus or minus pixels |
| `"auto"` | The content's own size (only in `size`) |

### Files

A file is a path inside the theme's folder, with `/` between folders: `"fonts/Inter-Regular.ttf"`. Paths cannot leave the folder (no leading `/`, no `..`). Built-in files are named with `@`:

| Name | What |
| --- | --- |
| `@sans` | Inter Regular |
| `@sans-bold` | Inter SemiBold |
| `@mono` | Noto Sans Mono |
| `@bitmap` | The 10x20 bitmap fallback font |
| `@logo` | Catnip's logo |
| `@icons/<name>` | A built-in icon, such as `@icons/reboot` |

### Templates

Text in `label`, `countdown` and `clock` widgets is a template: `{variable}` is replaced, `{{` and `}}` are literal braces. A misspelt variable is reported when the theme loads.

| Variable | Value |
| --- | --- |
| `{selected.title}` | The selected entry's title |
| `{selected.subtitle}` | Its subtitle, such as the kernel version |
| `{selected.os}` | Its OS id from os-release, such as `arch` |
| `{selected.id}` | Its entry id |
| `{default.title}` | The entry the countdown boots |
| `{seconds}` | Seconds left on the countdown |
| `{time}` | `HH:MM`, from the firmware clock |
| `{date}` | `YYYY-MM-DD`, from the firmware clock |
| `{entries.count}` | How many entries the menu has |
| `{secureboot}` | `on`, `off` or `unsupported` |
| `{firmware.vendor}` | The firmware's vendor string |
| `{catnip.version}` | Catnip's version |

## `[theme]`

| Key | Type | Meaning |
| --- | --- | --- |
| `name` | string | The name `catnipctl check` and the problem list show |
| `format` | integer | The theme format, `1`. A newer format gives a warning and what this Catnip knows still applies. |
| `extends` | string | A parent theme, by folder name or built-in name. See [inheritance](#inheritance-and-overrides). |
| `author`, `description`, `version`, `preview`, `license` | string | Information only |

## `[palette]`

Named colours that every other colour can refer to as `$name`. Names hold lower-case letters, digits, `_` and `-`. A colour can refer to another palette colour, but not to itself.

Every theme starts from the built-in palette, and Catnip's own screens use these names, so a theme that changes them recolours the editor, the log and the dialogs too:

| Name | Default | Used for |
| --- | --- | --- |
| `bg` | `#11111b` | The background's bottom |
| `bg_top` | `#1e1e2e` | The background's top |
| `surface` | `#181825e0` | Panels: the list, the editor, dialogs |
| `border` | `#313244` | Panel borders |
| `text` | `#cdd6f4` | Text |
| `strong` | `#f0f3ff` | Titles and typed text |
| `muted` | `#7f849c` | Secondary text |
| `accent` | `#89b4fa` | The selection |
| `on_accent` | `#11111b` | Text on the selection |
| `name` | `#94e2d5` | Parameter names in the editor |
| `warning` | `#f9e2af` | Warnings |
| `error` | `#f38ba8` | Errors |
| `good` | `#a6e3a1` | Preset chips that are on |

You can add your own names and use them in the theme.

## `[background]`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `color` | paint | `{ linear = ["$bg_top", "$bg"], angle = 90 }` | Under everything |
| `image` | file | none | An image over the colour. `""` removes a parent's image. |
| `fit` | string | `"cover"` | `"cover"` fills the screen and crops; `"contain"` fits inside; `"stretch"`; `"center"` at its own size; `"tile"` |
| `overlay` | paint | none | A tint over the image, for contrast: `"$bg/60"` |

## `[handoff]`

The frame Catnip leaves on the screen when it starts the OS, with `display.handoff = "color"` or `"image"` ([configuration.md](configuration.md#display)). A boot splash such as Mlem draws the same frame again, pixel for pixel, so it is simple on purpose: one colour, and at most one picture, never scaled.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `color` | colour | `[background]`'s colour if it is one colour, else `$bg` | The colour all over. Its alpha is ignored |
| `image` | file | none | A PNG in the theme's folder, drawn at its own size in the middle of the screen, over the colour |

The picture may come in more sizes, beside it: `logo.png`, then `logo@2x.png`, `logo@3x.png` and `logo@4x.png`. Catnip takes the one for its [scale](configuration.md#display), rounded down, or the next smaller one there is. It has to be a PNG of 8 bits a channel, or with a palette, and may have alpha; one with 16 bits a channel, or with a transparent colour outside a palette, is refused, because decoders do not all read those the same way. A built-in image (`@…`) cannot be the handoff picture: the boot splash has to have the same file.

```toml
[handoff]
color = "#1e1e2e"
image = "logo.png"
```

`sudo catnipctl handoff` prints the colour and each file, with its size and SHA-256, as the next boot will draw them; `catnip-preview --handoff image --screenshot frame.png` draws the frame.

## `[fonts]`

Font *roles*, each a file and a size in logical pixels (4 to 400). Widgets name a role, not a file, so changing a role changes every widget that uses it.

```toml
[fonts]
body = { file = "fonts/Inter-Regular.ttf", size = 18 }
title = { file = "@sans-bold", size = 30 }
```

The built-in roles, which Catnip's own screens use: `body` (`@sans`, 17), `bold` (`@sans-bold`, 17), `title` (`@sans-bold`, 26), `small` (`@sans`, 14) and `mono` (`@mono`, 15). The editor, the log and the problem list use `mono`; the error dialog `title`, `body` and `small`. Setting only `size` keeps the role's file, and the other way round. You can add your own roles.

Text in TrueType fonts is anti-aliased and sharp at any scale. A PSF font is a bitmap.

## Widgets

The screen is a list of `[[widget]]` tables, drawn in file order, so later widgets sit on top. A theme must have at least one `menu`. Every widget takes these keys:

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `type` | string | required | `menu`, `label`, `image`, `rect`, `countdown`, `clock`, `hints`, `details`, `snapshots` or `message` |
| `anchor` | string | `"center"` | Where it is placed: `top-left`, `top`, `top-right`, `left`, `center`, `right`, `bottom-left`, `bottom`, `bottom-right` |
| `offset` | `[x, y]` lengths | `[0, 0]` | Moved by this much from the anchor point. Positive `y` is down: a widget anchored at the `bottom` uses a negative `y` to move up. |
| `size` | `[width, height]` lengths | `["auto", "auto"]` | Its size; `"auto"` is the content's own size |
| `max_width`, `max_height` | length | none | Limits for an `auto` or percentage size, such as `"100% - 96"` |

### Layout

1. The screen's size in logical pixels is its size in pixels divided by the display scale.
2. Each widget's size is resolved: pixels, a share of the screen, or its content for `auto`, then limited by `max_width` and `max_height`.
3. Its position is the anchor point on the screen, plus `offset`, minus the same anchor point on the widget. So `anchor = "bottom"` centres it horizontally and sits it on the bottom edge.
4. A rectangle that would go off the screen is moved back inside it.

Only what changes is redrawn, so a template that shows `{time}` costs one small redraw a minute.

## Widget reference

Where a widget has `font` and `color` keys, `font` is a role from [`[fonts]`](#fonts), `color` a colour, and `align` one of `"left"`, `"center"` or `"right"`.

### `menu`

The entries. Arrows move the selection, Enter boots it.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `source` | string | `"entries"` | `"entries"` or `"tools"` (firmware setup, reboot, shut down). Without a `tools` menu, the tools come at the end of the entries menu, after a line. |
| `style` | string | `"list"` | `"list"`: rows that scroll; up and down move. `"grid"`: tiles that wrap into rows; the arrows move in two dimensions. |
| `columns` | `"auto"` or 1 to 64 | `"auto"` | For a grid: tiles to a row; `"auto"` fits as many as the width allows |
| `background` | paint | none | Behind the items |
| `border` | table | none | `{ width = 1, color = "$border", radius = 14 }` |
| `padding` | integer | `0` | Between the border and the items |
| `item` | table | | How items are laid out and drawn; see below |
| `badge` | table | | The "12 snapshots" badge on entries with snapshots: `font`, `text` (colour), `background` (paint) |
| `scrollbar` | table | | `visible` (`"auto"`, `"always"`, `"never"`), `color`, `track`, `width` (1 to 100) |

`item` holds the layout of each item:

| Key | Type | Meaning |
| --- | --- | --- |
| `width`, `height` | integer | A fixed size for every item (1 to 4000) |
| `icon_size` | integer | 0 to 1024; `0` shows no icon |
| `label` | string | Where the title goes: `"right"` of the icon, `"below"` it, `"hidden"`, or `"selected-only"` |
| `spacing` | integer | Between items |
| `padding` | integer | Inside each item |
| `indent` | integer | How far sub-entries are indented, in a list |
| `normal`, `selected`, `disabled` | table | The look of an item in each state |

and each state (`item.normal`, `item.selected`, `item.disabled`; `disabled` is an entry that cannot boot, such as one out of tries) takes:

| Key | Type | Meaning |
| --- | --- | --- |
| `background` | paint | Behind the item |
| `border` | table | `width` (0 to 64), `color`, `radius` (0 to 1000) |
| `text` | colour | The title |
| `subtitle` | colour | The subtitle (version) |
| `font` | font role | The title's font |
| `icon_scale` | number | 0.1 to 4: the icon grows or shrinks in this state, such as `1.1` for the selection |

```toml
[[widget]]
type = "menu"
style = "grid"
anchor = "center"
size = ["100% - 96", "auto"]
columns = "auto"
[widget.item]
icon_size = 112
label = "below"
width = 168
spacing = 20
[widget.item.selected]
background = "$accent/14"
border = { width = 2, color = "$accent", radius = 18 }
icon_scale = 1.1
```

Two menus can share the screen, one with `source = "entries"` and one with `source = "tools"`: the arrows move from one to the other at their edges.

### `label`

Fixed or templated text.

| Key | Default | Meaning |
| --- | --- | --- |
| `text` | | A [template](#templates), such as `"{selected.title}"` |
| `font` | `"body"` | |
| `color` | `"$text"` | |
| `align` | `"left"` | |

### `image`

| Key | Default | Meaning |
| --- | --- | --- |
| `file` | required | A [file](#files): `"logo.png"` or `"@logo"` |
| `opacity` | `100` | Percent from 0 to 100, or a fraction from 0.0 to 1.0 |

The image is scaled to the widget's `size`.

### `rect`

A panel or a separator.

| Key | Meaning |
| --- | --- |
| `fill` | A paint |
| `border` | `{ width, color, radius }` |
| `radius` | The corner radius, 0 to 1000 |

### `countdown`

The time left before the default entry boots, as text, a bar, or both.

| Key | Default | Meaning |
| --- | --- | --- |
| `format` | `"Booting {default.title} in {seconds} s. Press any key to stop."` | A template |
| `font` | `"body"` | |
| `color` | `"$accent"` | |
| `align` | `"left"` | |
| `bar` | none | A progress bar: `height` (1 to 1000), `color` (default `$accent`), `track`, `radius` |

With `bar` and no `format`, only the bar is drawn; with both, both.

### `clock`

| Key | Default | Meaning |
| --- | --- | --- |
| `format` | `"{time}"` | A template, such as `"{date} {time}"` |
| `font` | `"small"` | |
| `color` | `"$muted"` | |
| `align` | `"left"` | |

### `hints`

A legend of keys, built from the actual bindings in `[keys]`, so it is always right.

| Key | Default | Meaning |
| --- | --- | --- |
| `keys` | `["select", "boot", "edit", "snapshots", "log", "problems"]` | Which hints, in order: `select` (the arrows), or an action from [`[keys]`](configuration.md#keys): `boot`, `edit`, `snapshots`, `set_default`, `log`, `help`, `problems`. A hint whose action cannot apply, such as `snapshots` on an entry without any, is left out. |
| `separator` | three spaces | Between hints |
| `font` | `"small"` | |
| `color` | `"$muted"` | |
| `align` | `"left"` | |

### `details`

What the selected entry boots.

| Key | Default | Meaning |
| --- | --- | --- |
| `fields` | `["path", "cmdline"]` | Which lines, in order: `path` (the kernel or loader), `cmdline`, `version`, `id`, `title` |
| `font` | `"mono"` | |
| `color` | `"$muted"` | |
| `align` | `"left"` | |

### `snapshots`

The snapshot list that `S` or Tab opens. Without a `snapshots` widget, it is drawn with the defaults below.

| Key | Default | Meaning |
| --- | --- | --- |
| `style` | `"overlay"` | `"overlay"`: a card over the dimmed menu, placed by Catnip. `"panel"`: a panel placed like any widget, by `anchor`, `offset` and `size`. |
| `date_format` | `"%Y-%m-%d %H:%M"` | `%Y` (2026), `%y` (26), `%m` (12), `%b` (Dec), `%d` (08), `%e` (8), `%H`, `%M`, `%S`, `%%` |
| `font` | `"mono"` | |
| `color` | `"$text"` | |
| `background` | `"$surface"` | A paint |
| `border` | `{ width = 1, color = "$border", radius = 14 }` | |
| `padding` | `22` | 0 to 200 |
| `row.selected` | `{ background = "$accent", text = "$on_accent" }` | The selected row |
| `row.disabled` | `{ text = "$muted" }` | A snapshot that cannot boot |

### `message`

The banner that lists problems with the configuration, the entries or the theme. Problems must show somewhere: a theme without a `message` widget gets one at the top of the screen, with these defaults.

| Key | Default |
| --- | --- |
| `font` | `"body"` |
| `error` | `"$error"` |
| `warning` | `"$warning"` |
| `background` | `"$surface"` |
| `radius` | `10` |
| `padding` | `14` |

## Icons

Icons are found by name, and the first hit wins. The names tried, in order:

1. the entry's `icon` key in `catnip.toml`;
2. its os-release `ID`, then each `ID_LIKE` (an Arch kernel gives `arch`, EndeavourOS `endeavouros` then `arch`);
3. `generic-linux` or `generic-efi`.

For each name, Catnip looks for:

1. `icons/<name>.png` in the theme's folder, then in the themes it extends;
2. `/EFI/catnip/icons/<name>.png`, shared by every theme;
3. the built-in set: `generic-linux`, `generic-efi`, `windows`, `shell`, `fw-setup`, `reboot` and `shutdown` ([assets/icons](../assets/icons/README.md)).

Icons are scaled to `item.icon_size`, so draw them large (256x256 is plenty) with a transparent background.

## Inheritance and overrides

A theme is applied in layers, each over the one before:

1. the built-in palette, background and fonts (from `default-list`);
2. the parents named by `extends`, the furthest first (at most 8 deep);
3. the theme itself;
4. `[theme_overrides]` from `catnip.toml`.

Within a layer, a key that is set replaces the value and a key that is left out keeps it, table by table: `palette.accent = "..."` changes one colour and keeps the rest. `[[widget]]` is the exception: a layer that has any widgets replaces the whole list, so the order on screen is always the one you wrote. To change one widget of a parent, copy its widget list.

A theme on the ESP with a built-in theme's name replaces the built-in one, for `display.theme` and for `extends`. Files named in a layer are relative to that layer's own folder; in `[theme_overrides]`, to the selected theme's folder. `extends` in `[theme_overrides]` is ignored: set `display.theme` instead.

## When a theme is broken

A theme can never cost you the menu:

| Problem | What happens |
| --- | --- |
| An unknown key or a wrong value | Reported with its line; that key keeps its previous value and the rest applies |
| A widget with a problem it cannot draw around | Left out |
| An image that cannot be read | Left out |
| A font that cannot be read | Replaced by the built-in bitmap font |
| A `theme.toml` that does not parse, is missing, or has no menu | The built-in `default-list` is used, with `[theme_overrides]` |

Each problem is listed behind `P` and by `catnipctl check`, with the file and line.
