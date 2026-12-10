# Icons

The icons every theme can fall back on, compiled into Catnip and named in
themes as `@icons/<name>` (DESIGN.md, Icons). Each is Catnip's own drawing,
under Catnip's licence; `windows.svg` is a generic application window, not
Microsoft's logo, and Catnip ships no distribution logos. Put those, as
`<os id>.png`, in a theme's `icons/` folder or in `/EFI/catnip/icons/`.

| Icon | For |
| --- | --- |
| `generic-linux` | Linux entries without an icon of their own |
| `generic-efi` | Other EFI applications |
| `windows` | Windows Boot Manager |
| `shell` | An EFI shell |
| `fw-setup`, `reboot`, `shutdown` | The built-in tools |

The PNGs are rendered from the SVGs at 256 pixels, so that they stay sharp
at 128 logical pixels on a 2x display:

```bash
for f in assets/icons/*.svg; do rsvg-convert -w 256 -h 256 "$f" -o "${f%.svg}.png"; done
```
