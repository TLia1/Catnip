# Catnip Bootloader — Design Document

*As of 2026-12-10*

## Contents

1. [Vision and goals](#vision-and-goals)
2. [Key decisions](#key-decisions)
3. [Architecture](#architecture)
4. [Repository layout](#repository-layout)
5. [Configuration system](#configuration-system)
6. [Boot entries and discovery](#boot-entries-and-discovery)
7. [Booting an entry](#booting-an-entry)
8. [Snapshot support](#snapshot-support)
9. [Kernel command-line editor](#kernel-command-line-editor)
10. [Rendering stack](#rendering-stack)
11. [Theme engine](#theme-engine)
12. [Input and the event loop](#input-and-the-event-loop)
13. [Persistence and the Boot Loader Interface](#persistence-and-the-boot-loader-interface)
14. [Security](#security)
15. [Robustness and fallbacks](#robustness-and-fallbacks)
16. [Tooling](#tooling)
17. [Testing strategy](#testing-strategy)
18. [Roadmap](#roadmap)
19. [Risks and open questions](#risks-and-open-questions)
20. [References](#references)

---

## Vision and goals

Catnip is a UEFI boot manager for Linux-first machines. Its look, its layout and its behaviour all come from text files. It boots filesystem snapshots as first-class entries and has a safe editor for the kernel command line.

It sits between two familiar styles: a GRUB-like list of text lines and a rEFInd-like row of OS icons. Switching between them, or building a new layout, is a theme change, not a code change.

**Goals**

- Theme everything from files: colours, fonts, background images, icon sets and the placement of every element on screen.
- Ship two menu styles, list and grid, and let themes place widgets freely around them.
- Boot Linux (EFI stub kernels and Unified Kernel Images), Windows and any other EFI application.
- Show filesystem snapshots under the entry they belong to and boot one in two key presses.
- Edit the kernel command line before booting, and optionally keep the fix for next time.
- Never strand the user: every config, theme or asset error degrades to a working menu.
- Follow existing standards (Boot Loader Specification, systemd Boot Loader Interface) so `bootctl`, `kernel-install` and `systemctl reboot --boot-loader-entry` work unchanged.
- Keep most of the code testable on a normal Linux desktop, without rebooting.

**Non-goals for 1.0**

- Legacy BIOS / CSM boot.
- A shell or scripting language like GRUB's.
- Writing to Linux filesystems (ext4, btrfs) from the bootloader.
- Unlocking encrypted disks: the initramfs does that.
- Network boot (PXE, HTTP boot).

## Key decisions

Catnip is a UEFI-only Rust program that hands Linux to the kernel's own EFI stub and draws its UI in software from TOML theme files. Each row below is settled for 1.0 unless the open questions say otherwise.

| Area | Decision | Why | Rejected |
| --- | --- | --- | --- |
| Firmware | UEFI only; x86_64 first, aarch64 second | Every PC sold in the last decade has UEFI; BIOS support doubles the work | BIOS + UEFI, as GRUB and Limine do |
| Language | Rust, `no_std` + `alloc`, the `uefi` crate, target `x86_64-unknown-uefi` | Memory safety in parsers and image decoders that read untrusted files; the same code builds for host tests | C with gnu-efi or EDK2; Zig |
| Linux boot | Load the kernel as an EFI image (EFI stub) with `LoadImage` + `StartImage` | The kernel does `ExitBootServices` and its own setup; Secure Boot verification comes for free | Implementing the x86 Linux boot protocol by hand |
| initrd | Serve initrds through the `LINUX_EFI_INITRD_MEDIA_GUID` LoadFile2 protocol | Works from any volume, concatenates several initrds, the kernel measures it | The old `initrd=` argument (same volume only) |
| Entry sources | Own config + BLS Type #1 files + UKIs + auto-detection | Distro `kernel-install` hooks already write BLS entries | A hand-written config only |
| Config format | A strict TOML subset; `catnip.toml` for behaviour, `theme.toml` per theme | Readable, has comments, easy for tools to generate | Custom DSL, KDL, JSON |
| Layout model | Widgets placed by anchor + offset + size; one `menu` widget whose `style` is `list`, `grid` or `carousel` | One engine covers both GRUB and rEFInd looks without a CSS engine | Full flexbox/CSS; hard-coded layouts |
| Rendering | Software canvas in RAM, copied to the screen with GOP `Blt`, dirty rectangles only | Works with every GOP pixel format; never reads slow video memory | Drawing straight into the framebuffer |
| Fonts | TrueType through `fontdue` (`no_std`) + an embedded bitmap fallback | Anti-aliased text at any size and DPI | Bitmap fonts only |
| Snapshots | `catnipctl` writes a manifest + a content-addressed kernel store on the ESP | Bootloader stays small and needs no btrfs driver; works with snapper and Timeshift | Reading btrfs natively (kept as a later option) |
| Persistence | EFI variables; the only file write is the boot-counting rename | Writing FAT from firmware is fragile on some boards | A state file on the ESP |
| License | Decide before the first commit | It decides which code can be borrowed: GRUB and rEFInd are GPL-3.0, systemd-boot is LGPL-2.1 | — |

## Architecture

Catnip is a thin UEFI layer (`catnip-efi`) around two portable libraries: `catnip-core` decides what to show and what to boot, and `catnip-ui` draws it. The firmware is reached only through a `Platform` trait, so the same libraries run in the desktop previewer and in host tests.

```mermaid
flowchart LR
    fw["<b>UEFI firmware</b><br/>GOP<br/>SimpleFileSystem<br/>SimpleTextInputEx<br/>Runtime variables<br/>Load/StartImage<br/>TCG2 (TPM)"]
    efi["<b>catnip-efi</b><br/>efi_main, event loop<br/>UefiPlatform<br/>Boot paths<br/>BLI variables<br/>Panic handler"]
    ui["<b>catnip-ui</b> (no_std)<br/>Theme loader<br/>Layout + widgets<br/>Compositor<br/>Fonts and images"]
    core["<b>catnip-core</b> (no_std)<br/>TOML + BLS parsers<br/>Entry discovery<br/>Snapshot manifest<br/>Menu state machine<br/>Line editor<br/>Platform trait"]
    preview["<b>catnip-preview</b><br/>DesktopPlatform<br/>Fixture entries<br/>Hot reload"]
    ctl["<b>catnipctl</b><br/>Install, update<br/>Snapshot sync<br/>Config check<br/>Overrides"]

    efi --> fw
    efi --> ui
    efi --> core
    ui --> core
    preview --> ui
    ctl --> core

    style efi stroke-width:3px
```

Only `catnip-efi` talks to the firmware; the rest also runs on Linux. Arrows point from a crate to what it calls. `catnipctl` shares only the parsers, so a file that passes `catnipctl check` parses the same way at boot.

### Platform trait

```rust
pub trait Platform {
    fn volumes(&self) -> Vec<Volume>;
    fn read_file(&self, vol: &VolumeRef, path: &EfiPath, max_len: usize) -> Result<Vec<u8>>;
    fn list_dir(&self, vol: &VolumeRef, path: &EfiPath) -> Result<Vec<DirEntry>>;
    fn display(&mut self) -> Option<&mut dyn Display>;   // None = text mode
    fn text_console(&mut self) -> &mut dyn TextConsole;
    fn wait(&mut self, events: &[EventKind]) -> Event;   // a key or a timer tick
    fn now_us(&self) -> u64;
    fn get_var(&self, ns: VarNamespace, name: &str) -> Option<Vec<u8>>;
    fn set_var(&mut self, ns: VarNamespace, name: &str, data: Option<&[u8]>) -> Result<()>;
    fn secure_boot(&self) -> SecureBootState;
}
```

Booting is deliberately not on the trait. It lives only in `catnip-efi`; the previewer just prints which entry and command line it would have booted.

### Boot flow

```mermaid
flowchart TD
    start["Firmware starts catnipx64.efi"] --> init["Init: logger, timers, watchdog off"]
    init --> config["Load catnip.toml (safe mode if invalid)"]
    config --> discover["Discover entries and snapshots"]
    discover --> show{"Show menu?"}
    show -- "yes" --> gfx["Init GOP, load theme (or built-in)"]
    show -- "no: hidden, no key" --> prepare
    gfx --> menuloop["Menu loop: wait, update, render"]
    menuloop -- "e" --> editor["Cmdline editor<br/>Enter boots, Esc returns"]
    editor -- "Esc" --> menuloop
    menuloop --> prepare["Load image, cmdline, initrd, BLI vars"]
    prepare --> startimg["StartImage hands over to the OS"]
    startimg -- "fails" --> error["Error dialog, EFI status"]
    error -- "back to menu" --> menuloop

    style menuloop stroke-width:3px
```

A hidden menu skips graphics; a failed boot returns to the menu. The fast path matters: with `menu = "hidden"` and no key pressed, Catnip goes from discovery straight to booting without touching GOP, fonts or images.

## Repository layout

Catnip is one Cargo workspace with five crates; only `catnip-efi` may depend on the `uefi` crate. Everything else compiles for the host, which is what makes unit tests, fuzzing and the desktop theme previewer possible.

```text
catnip/
├── Cargo.toml              # workspace, shared profiles
├── rust-toolchain.toml     # pinned toolchain + x86_64-unknown-uefi, aarch64-unknown-uefi
├── crates/
│   ├── catnip-core/        # no_std + alloc: TOML subset, config model, BLS/UKI parsing,
│   │                       #   entry model, menu state machine, line editor, Platform trait
│   ├── catnip-ui/          # no_std + alloc: canvas, compositor, fonts, images,
│   │                       #   theme loader, layout, widgets
│   ├── catnip-efi/         # the UEFI binary: efi_main, UefiPlatform, boot paths, BLI vars
│   ├── catnipctl/          # std: Linux CLI (install, check, snapshots, overrides)
│   └── catnip-preview/     # std: desktop window that renders a theme with fake entries
├── themes/                 # bundled themes: default-list, default-grid
├── assets/                 # fallback bitmap font, generic icons
├── initramfs/              # mkinitcpio hooks + dracut module for read-only snapshots
├── packaging/              # pacman hooks, snapper plugin, systemd units
├── xtask/                  # cargo xtask build | run | test | disk
├── tests/                  # QEMU integration tests, golden screenshots, fixtures
└── docs/
```

Build rules that matter from day one:

- `catnip-core` and `catnip-ui` start with `#![no_std]` and `extern crate alloc`. A CI job builds them for the host and for `x86_64-unknown-uefi`, so a stray `std` import fails fast.
- Release profile: `panic = "abort"`, `lto = true`, `opt-level = "s"`, `codegen-units = 1`. Target size for `catnipx64.efi` is under 2 MiB.
- The output is a PE32+ file named `catnipx64.efi` (`catnipaa64.efi` on ARM), installed as `/EFI/catnip/catnipx64.efi`.
- Keep `unsafe` inside `catnip-efi` and the canvas blit path. Each `unsafe` block gets a `// SAFETY:` comment, enforced by Clippy's `undocumented_unsafe_blocks` lint.
- Dependencies are reviewed for `no_std` support before adoption. Anything that parses files from the ESP must be fuzzable from the host.

## Configuration system

Behaviour lives in `catnip.toml`, looks live in a theme folder, and generated data (snapshots) lives in its own file, so a user edit can never clobber what a tool wrote and vice versa. All paths are on the ESP that Catnip was loaded from, found through `LoadedImage.DeviceHandle`.

### Files on the ESP

| Path | Contents | Written by |
| --- | --- | --- |
| `/EFI/catnip/catnipx64.efi` | The bootloader | `catnipctl install` |
| `/EFI/catnip/catnip.toml` | Behaviour, display, manual entries | The user |
| `/EFI/catnip/themes/<name>/` | `theme.toml`, images, fonts, icons | The user or theme packages |
| `/EFI/catnip/icons/` | Shared icon set, used when a theme has none | Catnip package |
| `/EFI/catnip/snapshots.toml` (+ `.bak`) | Snapshot manifest | `catnipctl snapshots sync` only |
| `/EFI/catnip/store/` | Content-addressed kernels and initrds for snapshots, and `captured.toml`, the index of what was captured | `catnipctl` only |
| `/EFI/catnip/drivers/` | Optional EFI filesystem drivers | The user |
| `/loader/entries/*.conf` | BLS Type #1 entries | `kernel-install`, distro hooks |
| `/EFI/Linux/*.efi` | Unified Kernel Images | `ukify`, mkinitcpio, dracut |

The last two locations are also searched on an XBOOTLDR partition (GPT type `bc13c2ff-59e6-4262-a352-b275fd6f7172`) when one exists.

### catnip.toml

```toml
# /EFI/catnip/catnip.toml
version = 1                    # config format version, for future migrations

[boot]
timeout = 5                    # seconds; 0 = boot default at once; -1 = wait forever
default = "@saved"             # an entry id, "@saved" (last booted) or "@first"
menu = "visible"               # visible | hidden (shown only when a key is pressed)

[display]
theme = "midnight"
resolution = "native"          # native | keep | "1920x1080"
scale = "auto"                 # auto | 1 | 1.5 | 2

[theme_overrides]              # merged over the theme: recolour without copying it
palette.accent = "#89b4fa"

[editor]
mode = "enabled"               # enabled | disabled | password
presets = ["nomodeset", "systemd.unit=rescue.target", "systemd.unit=emergency.target"]

[discovery]
bls = true
uki = true
windows = true
efi_apps = true                # other loaders found under /EFI/*/
firmware_setup = true
snapshots = true
hide = ["auto-efi-*shell*"]    # glob on entry ids

[keys]
edit = ["e"]
snapshots = ["s", "Tab"]
set_default = ["d"]

[[entry]]
id = "arch"
title = "Arch Linux"
icon = "arch"
volume = "esp"                 # esp | "PARTUUID=…" | "LABEL=…"
kernel = "/vmlinuz-linux"
initrd = ["/intel-ucode.img", "/initramfs-linux.img"]
options = "root=PARTUUID=… rw rootflags=subvol=@ quiet"
snapshots = "root"             # attach the snapshot group "root" from the manifest

[[entry]]
id = "arch-fallback"
parent = "arch"                # shown as a sub-entry, inherits every unset field
title = "Fallback initramfs"
initrd = ["/intel-ucode.img", "/initramfs-linux-fallback.img"]

[[entry]]
id = "windows"
title = "Windows 11"
efi = "/EFI/Microsoft/Boot/bootmgfw.efi"
volume = "auto"                # search every FAT volume
```

### Parser

- Catnip ships its own strict TOML-subset parser in `catnip-core`: tables, arrays of tables, dotted keys, strings, integers, floats, booleans, arrays and inline tables. Datetimes are not supported; dates are plain strings.
- Writing it in-house (roughly 600–800 lines) buys exact line and column numbers in errors, `no_std` support and a small binary. It is fuzzed with `cargo-fuzz` from the first week.
- Parsing runs in two passes: text → syntax tree, then tree → typed structs with defaults. The second pass collects every diagnostic instead of stopping at the first.
- An unknown key is a warning. A key with the wrong type is an error for that key only; it falls back to its default and the rest of the file still applies.
- `catnipctl check` runs the same parser on Linux, so mistakes are caught before a reboot.

### When the config is broken

A file that fails to parse puts Catnip in safe mode: built-in defaults, auto-discovered entries, the embedded theme, and a banner such as `catnip.toml:42:9 expected a string`. A key opens the full list of diagnostics. Catnip never shows a black screen because of a typo in its own config.

## Boot entries and discovery

Every bootable thing becomes one `Entry` with a stable id, whatever its source; the menu, the theme, the editor and the persistence code only ever see this model. Stable ids matter because `@saved`, one-shot boots and saved command-line overrides all refer to them.

### Data model

```rust
pub struct Entry {
    pub id: EntryId,                 // stable across reboots
    pub title: String,
    pub subtitle: Option<String>,    // e.g. kernel version "6.12.4-arch1-1"
    pub icon: IconRef,               // explicit name, or derived from os_id
    pub os_id: Option<String>,       // "arch", "fedora", "windows" (from os-release)
    pub kind: EntryKind,
    pub origin: Origin,              // Config | Bls(path) | Uki(path) | Auto | Snapshot
    pub children: Vec<Entry>,        // fallbacks, other kernels, snapshots
    pub tries: Option<BootCounter>,  // from "+3-0" in a BLS file name
    pub badges: Vec<Badge>,          // Snapshot, Uki, Edited, Default, BadBoot
    pub sort_key: SortKey,
}

pub enum EntryKind {
    Linux { volume: VolumeRef, kernel: EfiPath, initrds: Vec<EfiPath>, cmdline: String },
    Uki   { volume: VolumeRef, path: EfiPath, cmdline: Option<String> },
    Efi   { volume: VolumeRef, path: EfiPath, args: Option<String> },
    FirmwareSetup,
    Reboot,
    Shutdown,
}
```

### Sources

| Source | Where Catnip looks | Becomes | Id |
| --- | --- | --- | --- |
| Manual entries | `[[entry]]` in `catnip.toml` | Any kind | Its `id` key |
| BLS Type #1 | `/loader/entries/*.conf` on ESP and XBOOTLDR | `Linux` | File name without `.conf` and boot-counting suffix |
| UKIs (BLS Type #2) | `/EFI/Linux/*.efi` | `Uki`; title and icon read from the `.osrel` section, version from `.uname` | File name |
| Windows | `/EFI/Microsoft/Boot/bootmgfw.efi` on every FAT volume | `Efi` with the `windows` icon | `auto-windows`; on a second volume `auto-windows-<first 8 hex digits of its PARTUUID>` |
| Other EFI loaders | `/EFI/*/*.efi`, skipping Catnip itself, `/EFI/BOOT`, `/EFI/Linux`, `/EFI/Microsoft`, shim's helpers, and GRUB next to a shim | `Efi`, titled after the directory (`ubuntu` → Ubuntu) | `auto-efi-<dir>-<file stem>` in lower case, such as `auto-efi-tools-shellx64`; a copy on another volume adds `-<PARTUUID prefix>` |
| Snapshots | `/EFI/catnip/snapshots.toml` | Children of their parent entry | `snap-<group>-<number>` |
| Built-ins | — | `FirmwareSetup` (only if the firmware supports it), `Reboot`, `Shutdown` | `fw-setup`, `reboot`, `shutdown` |

BLS keys Catnip reads: `title`, `version`, `machine-id`, `sort-key`, `linux`, `initrd` (repeatable), `options` (repeatable, joined with spaces), `efi`, `devicetree` and `architecture`. Unknown keys are ignored, as the specification requires.

### Merging and order

1. Manual entries load first. An auto-detected entry that points at the same file as a manual one is dropped.
2. Entries whose id matches a `discovery.hide` glob are removed.
3. BLS and UKI entries sort by `sort-key`, then by version with the newest first (UAPI version comparison, like `strverscmp`), then by title.
4. Entries whose boot counter reached `+0-N` sort last and get the `BadBoot` badge.
5. Built-ins go to a separate `tools` source, so themes can show them as a second row of small icons.

### Icons

Icon lookup stops at the first hit. The names tried, in order: the entry's `icon` key, its os-release `ID`, each `ID_LIKE` value, then `generic-linux` or `generic-efi` (tools have their own: `fw-setup`, `reboot`, `shutdown`, `shell`). For each name: the theme's `icons/<name>.png` (then those of the themes it extends) → `/EFI/catnip/icons/<name>.png` → the built-in set.

### Volumes and filesystems

UEFI firmware can only read FAT, so kernels must sit on the ESP or an XBOOTLDR partition. That is the BLS model and the default on Arch when the ESP is mounted at `/boot`.

- Catnip lists volumes with `LocateHandleBuffer(SimpleFileSystem)`. `EFI_PARTITION_INFO_PROTOCOL` gives each partition's type GUID, which marks XBOOTLDR, and its unique GUID, which resolves `volume = "PARTUUID=…"`; on firmware older than UEFI 2.7 the HardDrive node of the device path supplies the PARTUUID.
- `LABEL=` resolves through the FAT volume label (`EFI_FILE_SYSTEM_VOLUME_LABEL`).
- For kernels on ext4 or btrfs, Catnip can load EFI filesystem drivers from `/EFI/catnip/drivers/` at startup (for example the efifs project). It calls `LoadImage`, `StartImage`, then `ConnectController` so new `SimpleFileSystem` handles appear. This is an advanced, opt-in feature.
- BLS paths use `/`; UEFI file paths use `\`. One function, `EfiPath::from_bls`, converts them, and nothing else touches separators.

## Booting an entry

Catnip never implements an OS boot protocol itself: every entry kind ends in `LoadImage` + `StartImage`, and the loaded image (the kernel's EFI stub, a UKI, or Windows Boot Manager) does the rest. If `StartImage` returns, the boot failed, and Catnip shows the EFI status and the path, then returns to the menu.

### Linux with the EFI stub

1. **Read the kernel** into a `LoaderData` buffer allocated with `AllocatePages`. Reading it ourselves, instead of passing only a device path, lets Catnip hash it for TPM measurement and report a precise error.
2. **Load it** with `LoadImage(BootPolicy = false, parent = Catnip, device_path, source_buffer)`. Under Secure Boot the firmware checks the signature against `db` and `dbx` at this step; when shim is present, verify through shim's protocol so MOK-signed kernels work.
3. **Set the command line**: write it as a NUL-terminated UCS-2 string into the new image's `LoadedImage.LoadOptions`, with `LoadOptionsSize` in bytes.
4. **Serve the initrds**: create a handle with the device path `VenMedia(5568e427-68fc-4f3d-ac74-ca555231cc68)/End` (`LINUX_EFI_INITRD_MEDIA_GUID`). Install `EFI_LOAD_FILE2_PROTOCOL` on it; it returns all initrds concatenated, microcode first. The stub asks once for the size, then for the data. Linux 5.8 and later use this path on x86 and arm64.
5. **Write Boot Loader Interface variables**: `LoaderEntrySelected`, `LoaderTimeExecUSec` and the rest (see [Persistence](#persistence-and-the-boot-loader-interface)).
6. **Free UI memory**: back buffer, glyph cache, decoded images. The [handoff frame](#handoff) is drawn just before `StartImage`.
7. **Re-arm the watchdog** with `SetWatchdogTimer(300, …)`. Catnip disables it while the menu is open; re-arming means a kernel that hangs before `ExitBootServices` resets the machine instead of freezing.
8. **`StartImage`**. On return: uninstall the LoadFile2 handle, unload the image, show the error, go back to the menu.

Kernels older than 5.8 need the legacy fallback: an `initrd=\path` argument appended to the command line, which only works for files on the kernel's own volume. Catnip offers it behind a per-entry `legacy_initrd = true` key.

### Handoff

The last frame Catnip shows is the first one the OS's boot splash finds, and a splash that knows exactly what it is can draw it again, pixel for pixel, and go on from there with no visible change. So Catnip does not clear the screen before `StartImage`: it draws a handoff frame, chosen by `display.handoff`, and says in a volatile EFI variable what it drew. Mlem, the boot splash of the same family, reads it (Mlem's `docs/design/handoff.md`).

| `display.handoff` | The frame |
| --- | --- |
| `"firmware"`, the default | Black, with the firmware's logo from the ACPI BGRT where the BGRT says, if its status says it was displayed and not turned, the mode is the firmware's, and the logo fits; otherwise centred |
| `"color"` | The theme's `[handoff]` colour |
| `"image"` | That colour, and the theme's handoff picture for the scale, centred, unscaled |
| `"black"` | Black |

- **One formula.** The picture is blended on the colour as `(p × a + c × (255 − a) + 127) / 255`, per channel, with straight alpha on 8-bit sRGB values: no scaling, no gamma, no premultiplied rounding. Mlem uses the same; `cargo xtask golden` in Mlem compares the two, pixel for pixel. The firmware's logo, a BMP, is opaque.
- **The same file.** Only PNGs of 8 bits a channel or with a palette are taken, and no transparent colour outside a palette, so that every decoder reads the same pixels. `catnipctl handoff` names the files and their SHA-256, for the splash to bundle them.
- **`CatnipHandoff-fc5bb4a2-d358-4229-b701-c4f8d1c51ee2`**, written with `BOOTSERVICE_ACCESS | RUNTIME_ACCESS` and so gone at the next reset: 72 bytes, little-endian. Version 1; flags (bit 0: Catnip drew the frame, bit 1: there is a picture); the mode's width and height; the colour as `0x00RRGGBB`; where the picture came from (0 none, 1 the firmware's logo, 2 the theme); its rectangle; the SHA-256 of its file, or of the BGRT's image.
- **The mode.** With a hidden menu, Catnip opens GOP for the handoff frame alone, in `display.resolution`; with the menu open, it keeps the menu's mode. The firmware's mode is read before anything changes it: the BGRT's offsets are only good in it.
- **Without GOP**, Catnip clears the text console as before, and deletes the variable, so that nothing says a frame is there.
- **If the boot fails**, `StartImage` returns, and the menu is drawn again in full over the handoff frame.

Painting it takes about 4 ms in QEMU, and with a change of mode about 19 ms.

### Unified Kernel Images

- A UKI is booted exactly like an EFI application. Catnip does not unpack it.
- To label it without running it, Catnip parses the PE section table and reads `.osrel` (title, `ID`, `ID_LIKE` for the icon), `.uname` (version) and `.cmdline` (shown in the details widget).
- A command line passed in `LoadOptions` replaces the embedded `.cmdline` only when Secure Boot is off; systemd-stub ignores it otherwise. The editor says so instead of letting the user type an edit that will be dropped.

### Chainloading EFI applications

- Windows, other distributions' loaders, memtest86+ and the EFI shell are loaded by device path: the volume's partition device path plus a `FilePath` node.
- Optional `args` go into `LoadOptions` as for Linux.
- BitLocker: launching `bootmgfw.efi` from another loader is normally fine under Secure Boot with PCR 7 binding. Other TPM policies can trigger a recovery-key prompt, so test this before relying on it.

### Built-in actions

- **Firmware setup**: set bit `EFI_OS_INDICATIONS_BOOT_TO_FW_UI` (`0x1`) in the `OsIndications` variable, then `ResetSystem(EfiResetCold)`. Shown only if `OsIndicationsSupported` has that bit.
- **Reboot / Shutdown**: `ResetSystem(EfiResetCold)` / `ResetSystem(EfiResetShutdown)`.
- **Devicetree** (aarch64, later): the BLS `devicetree` key loads a DTB and installs it as the `EFI_DTB_TABLE` configuration table before `StartImage`.

## Snapshot support

Snapshots appear as children of the entry they belong to, and booting one uses the kernel and initramfs that were installed when the snapshot was taken, with `rootflags=subvol=` pointing at it. The heavy lifting happens in Linux (`catnipctl`); the bootloader only reads a manifest.

### Why the kernel must travel with the snapshot

A snapshot from two weeks ago contains `/usr/lib/modules/` for the kernel of two weeks ago. Booting today's kernel on it fails as soon as a module loads. GRUB-btrfs gets away with this because `/boot` sits inside the snapshot; with the ESP mounted at `/boot`, the kernel is not in the snapshot at all. So Catnip must keep a copy of each snapshot's kernel and initramfs on the ESP.

### The three parts

1. **`catnipctl snapshots sync`** (Linux, runs after every snapshot create or delete, and after kernel updates)
    - Lists snapshots through a provider: snapper (each snapshot's `info.xml`, read directly, so the `snapper` binary is not needed), Timeshift's btrfs layout (`<date>/@` and `info.json`), or plain numbered folders (`directory`). ZFS boot environments can be a later provider.
    - For each snapshot, finds its kernel version: the newest `/usr/lib/modules/<version>/vmlinuz` inside the snapshot whose `pkgbase` is the parent entry's kernel package (`linux` for `/vmlinuz-linux`). The initramfs is generated into `/boot` and is not in the snapshot, so `catnipctl snapshots capture` copies the parent entry's current kernel and initrds into the store before each snapshot and each kernel update (the snapper plugin and the pacman hook run it), and records them in `store/captured.toml` under the entry and the kernel version from the bzImage header. A snapshot boots the capture of its own kernel version; a snapshot whose version was never captured is listed with the reason and cannot boot.
    - Copies files into `/EFI/catnip/store/<sha256>-<name>` (written to a temp file, synced, then renamed). Content addressing means 30 snapshots sharing one kernel cost one copy.
    - Each snapshot's subvolume comes from the mount table (the mount's btrfs root plus the rest of the path), or from a `subvolume` template in the settings; `readonly` from `btrfs property get`.
    - Writes `snapshots.toml` to a temp file, parses it back with the bootloader's parser, then renames it over the old one, keeping the previous file as `snapshots.toml.bak`. A manifest that would only differ in `generated` is left alone.
    - A size budget (`store_max_mb`) keeps the current kernels and drops the oldest snapshots from the manifest first, and says so. Then store files and captures that nothing references are removed; `catnipctl snapshots gc` does only that.
2. **The manifest** (`/EFI/catnip/snapshots.toml`, generated, never edited by hand)
3. **The bootloader side**: parse the manifest, attach each group to its parent entry, show the submenu, boot.

```toml
# Generated by catnipctl — do not edit
version = 1
generated = "2026-12-10T09:12:00Z"

[[group]]
id = "root"
attach = "arch"                 # entry id or glob; "@default" = the default Linux entry
provider = "snapper"

[[snapshot]]
group = "root"
number = 142
title = "pacman -Syu"
date = "2026-12-08T21:14:00Z"   # ISO 8601, sorts as a string
kind = "pre"                    # single | pre | post | timeshift | manual; a post has pre = N
kernel_version = "6.12.4-arch1-1"
kernel = "/EFI/catnip/store/9f2c…-vmlinuz"
initrd = ["/EFI/catnip/store/77de…-intel-ucode.img", "/EFI/catnip/store/1ab3…-initramfs.img"]
options = "root=PARTUUID=… rw rootflags=subvol=/@snapshots/142/snapshot quiet catnip.overlay=1"
readonly = true
```

`catnipctl` builds `options` from the parent entry's command line by replacing the `subvol=` (or `subvolid=`) part of `rootflags`, or adding one, and appends `catnip.overlay=1` to read-only snapshots. The bootloader does no string surgery on command lines. A snapshot that cannot boot carries `unavailable = "reason"` instead of `kernel`.

`catnipctl`'s own settings live in `/etc/catnip/catnipctl.toml`; without it, snapper's `/.snapshots` is used if it exists, attached to the default entry:

```toml
[snapshots]
store_max_mb = 1024                 # the kernel store's budget on the ESP

[[snapshots.group]]
id = "root"                         # part of each snapshot's entry id
provider = "snapper"                # snapper | timeshift | directory
path = "/.snapshots"
attach = "@default"                 # an entry id, a glob, or @default
# subvolume = "/@snapshots/{name}/snapshot"   # when the mount table cannot tell
```

`catnip.toml`'s `snapshots = "root"` on an entry wins over a group's `attach`.

### In the menu

- The parent entry shows a badge such as "42 snapshots". The `snapshots` key (default `s` or `Tab`) opens the list.
- Each row shows date, kind, kernel version and description, newest first. Snapper pre/post pairs are grouped on one row with two boot targets: Left and Right pick the `pre` or the `post`.
- The list opens as a card over the dimmed menu (`style = "overlay"`, the default), or as a panel placed like any widget (`style = "panel"`); themes style it with the `snapshots` widget. Enter boots the selected snapshot, `e` edits its command line first, Esc goes back.
- A snapshot that cannot boot (no capture of its kernel, store files missing) stays visible but disabled, with the reason.

### Booting a read-only snapshot

Snapper snapshots are read-only, and systemd cannot boot cleanly on a read-only root. Catnip ships a small initramfs hook that runs when the command line has `catnip.overlay=1`. It mounts the snapshot read-only as the lower layer of an overlayfs with a tmpfs upper layer (under `/run/catnip`), so the system runs normally and every change disappears at reboot. Other file systems in `fstab`, such as `/home`, mount as usual.

| Initramfs | Hook | How |
| --- | --- | --- |
| mkinitcpio, busybox (`base udev …`) | `catnip-overlay`, after `filesystems` | Wraps `mount_handler`: the root mounts on `/run/catnip/lower`, the overlay on the new root, and the snapshot's `fstab` line for `/` is commented out in the upper layer so systemd does not remount the overlay with btrfs options. If the overlay fails, the snapshot boots read-only. |
| mkinitcpio, systemd (`base systemd …`) | `sd-catnip-overlay` | `catnip-overlay.service`, conditioned on `catnip.overlay=1`, runs `systemd-volatile-root overlay /sysroot` before `initrd-root-fs.target` |
| dracut | `90catnip-overlay` (`add_dracutmodules+=" catnip-overlay "`) | A `pre-pivot` hook moves `$NEWROOT` under the overlay, as the busybox hook does |

The snapshot list carries a one-line notice for the selected snapshot: a read-only one says that changes vanish at reboot and that `catnipctl rollback N` keeps it. The hook must be in the initramfs that gets captured into the store; `catnipctl snapshots capture` warns when `lsinitcpio` or `lsinitrd` shows it is missing (`catnipctl doctor` will check it too).

### Rolling back

`catnipctl rollback NUMBER` makes a snapshot the system its entry boots, then resyncs. On a flat layout (the entry boots `rootflags=subvol=@`) it mounts the top level of the file system, renames `@` to `@.pre-rollback-<date>` and puts a writable snapshot of the chosen one in its place, undoing the renames if a step fails. An entry that boots the default subvolume gets `snapper rollback NUMBER` instead. When the snapshot's kernel differs from the installed one, the captured kernel and initramfs are copied back over the entry's files on the ESP, so the next boot matches the restored `/usr/lib/modules`. `--dry-run` prints the plan; without a terminal, `--yes` is required.

### Later: native discovery

With a btrfs EFI driver loaded from `/EFI/catnip/drivers/`, Catnip could list subvolumes itself. Two caveats keep this out of 1.0: the driver may only expose the default subvolume, and the kernel and initramfs still have to come from somewhere.

## Kernel command-line editor

Pressing `e` on a Linux entry opens an editor on its full command line: Enter boots the edited line once, Ctrl+S saves it as an override and boots, Esc throws it away. Edits never change `catnip.toml` or BLS files from inside the bootloader.

### Screen

- Top: the entry title and the kernel path.
- Middle: the command line in the theme's `mono` font, soft-wrapped to the editor width, with `key=value` tokens coloured and warnings underlined.
- Below: a row of preset chips from `editor.presets` (`nomodeset`, `systemd.unit=rescue.target`…). Tab moves focus there; Space toggles a chip, which adds or removes that token.
- Bottom: a hint bar with the keys, and any warnings in words.
- An "advanced" toggle (F2) also exposes the kernel path and initrd list for editing, for when a file name itself has the typo.

### Keys

| Key | Action |
| --- | --- |
| ← → | Move one character |
| Ctrl+← / Ctrl+→ | Move one parameter (space-separated token) |
| Home / End, Ctrl+A / Ctrl+E | Start / end of the line |
| Backspace / Delete | Delete one character |
| Ctrl+W | Delete the previous parameter |
| Ctrl+K / Ctrl+U | Delete to the end / to the start |
| Ctrl+Z | Undo (64 steps) |
| Ctrl+R | Revert to the original line |
| Tab | Complete a parameter name, or move to the preset chips |
| Enter or F10 | Boot once with the edited line |
| Ctrl+S | Save as an override, then boot |
| Esc | Discard and return to the menu |

Firmware quirk: Ctrl and Alt combinations need `SimpleTextInputEx`. Some firmware only offers plain `SimpleTextInput`, which reports Ctrl+letter as control codes `0x01`–`0x1A`. The input layer maps both to the same key events, and F-keys and Home/End arrive as scan codes.

### Implementation

- `LineEditor` lives in `catnip-core` as pure logic: a `Vec<char>` buffer, a cursor, an undo stack and a `handle(KeyEvent) -> EditorAction` method. It has no drawing code.
- Unit tests feed key sequences and check the buffer. Property tests (proptest) check that the cursor always stays in bounds.
- The widget that draws it lives in `catnip-ui` and only reads its state.
- Above 2048 bytes (the x86 kernel's default `COMMAND_LINE_SIZE`) the editor warns; the kernel would truncate the line.

### Typo assistance

None of these checks blocks booting; each one is a warning line under the editor.

- Did-you-mean: a token within edit distance 2 of a known parameter is flagged (`nomodset` → `nomodeset`). The known list covers common kernel, systemd, mkinitcpio and dracut parameters and is compiled in.
- Duplicate keys, such as two `root=`, are flagged.
- Unbalanced quotes are flagged.
- `root=PARTUUID=…` and `resume=PARTUUID=…` are checked against the GPT partitions the firmware sees.
- Later: `root=UUID=…` is a filesystem UUID, so checking it means reading the superblock (ext4, btrfs, xfs) through `BlockIo`. Each is a fixed offset, so this is small work for a big win.

### Saved overrides

- Ctrl+S stores the line in an EFI variable `CatnipOverrides` under Catnip's own vendor GUID, as a map of entry id → command line.
- The budget is 4 KiB in total: NVRAM space is small, and every write wears flash. Catnip writes only when the value changes.
- Entries with an override get an `edited` note. In the editor, Ctrl+O puts the original line back; saving it with Ctrl+S deletes the override.
- If an entry id disappears (say, after a kernel update renamed its BLS file), its override is dropped and logged.
- From Linux: `catnipctl overrides list | clear | promote <id>`. `promote` writes the fix into `catnip.toml` or the BLS file, then clears the variable.

### Lockdown

Anyone who can edit the command line can boot `init=/bin/sh`, so `editor.mode` controls it:

- `enabled`: the default without Secure Boot.
- `disabled`: the `e` key does nothing and the hint is hidden. With Secure Boot on and `editor.mode` unset, this is the default.
- `password`: asks for a password hashed in `catnip.toml` (PBKDF2-HMAC-SHA256 in passlib's `$pbkdf2-sha256$` format, made by `catnipctl password`), compared in constant time, with a growing delay after each failure (1, 2, 4, 8, 16, then 30 s; keys typed while it waits are dropped). The editor stays unlocked until the next boot. Argon2id was the other candidate; PBKDF2 won because it needs no memory-hard allocation at boot and fits in a page of `no_std` code on top of the SHA-256 Catnip already has.

A password in a config file on an unencrypted ESP only stops casual users: anyone with physical access can edit the ESP from another OS. Real protection needs Secure Boot, UKIs and TPM-bound disk encryption (see [Security](#security)).

## Rendering stack

Catnip draws everything in software into a RAM back buffer and copies only the changed rectangles to the screen with GOP `Blt`. This works on every firmware, never reads video memory, and keeps a selection change to two small copies.

### Display

- At startup Catnip queries the Graphics Output Protocol (GOP) modes and picks one from `display.resolution`. `native` prefers the panel's preferred timing from `EFI_EDID_ACTIVE_PROTOCOL` (or `EFI_EDID_DISCOVERED_PROTOCOL`); without EDID it keeps the firmware's current mode, which firmware sets to the panel's own for its logo (OVMF uses QEMU's display size), unless that is below 800x600, and then takes the largest mode; `keep` leaves the current mode.
- The kernel inherits this mode for `efifb`/`simpledrm`, so the native mode also gives a cleaner handoff.
- Mode switches are slow and can flicker on real hardware: switch once, before the first frame.
- No GOP, or a failed mode set, means text mode: the same menu model drawn with `SimpleTextOutput` in 16 colours. Every feature except images works there.
- `debug.serial = true` mirrors the log (and, in text mode, the menu) to the serial console. That is invaluable in QEMU.

### Canvas

- `Canvas { width, height, stride, pixels: Vec<u32> }`, premultiplied alpha, stored in the byte order of `EFI_GRAPHICS_OUTPUT_BLT_PIXEL` (blue, green, red, reserved).
- Using the Blt pixel layout means `Blt(EfiBltBufferToVideo)` works the same for every GOP pixel format, including `PixelBltOnly`. Writing directly to the framebuffer is an optional fast path for BGR8 modes where `Blt` measures slow.
- Drawing operations: fill rectangle, rounded rectangle with anti-aliased corners, border, linear gradient, image blit with alpha and opacity, text run.
- Never call `Blt(EfiBltVideoToBltBuffer)`: reading back video memory is extremely slow on real GPUs.

### Compositor

1. At theme load, background and static widgets (logo, fixed labels, panels) are drawn once into a **base canvas**.
2. Dynamic widgets (menu, countdown, clock, details) report the rectangles they dirtied after each state change.
3. For each dirty rectangle: copy that region from base to the back buffer, redraw the dynamic widgets that intersect it, then `Blt` just that region.
4. A selection change dirties the old and new item; the countdown dirties its own box once per second. A full-screen copy happens only on the first frame, when a full-screen view (editor, log, error dialog) opens or closes, and after a theme or mode change.

### Images

- Formats: PNG first, BMP (trivial) and QOI (a small, fast decoder). JPEG can come later for wallpapers.
- The PNG decoder must work in `no_std` + `alloc` and be fuzzed. Evaluate existing crates in M0; QOI and BMP are the fallback if none fits.
- PNG goes through `minipng` (0BSD, no `unsafe`), used as a patched copy in `third_party/` until two panics the fuzzer found on broken deflate streams are fixed upstream; `third_party/README.md` lists the changes.
- Each image is decoded, premultiplied and scaled once to its final size (area-average when shrinking, bilinear when enlarging), then cached.
- Background `fit` modes: `cover`, `contain`, `stretch`, `center`, `tile`.
- Guards: refuse images over 8192 × 8192 pixels or 128 MiB decoded. On allocation failure, drop images and keep the text UI.

### Fonts and text

- TrueType/OpenType through `fontdue`, which is `no_std`. Glyphs are rasterised on first use into a cache keyed by font, size and glyph, then blended with the text colour.
- Text layout handles left to right only, with kerning, alignment, single-line ellipsis truncation and multi-line wrap. No complex shaping and no right-to-left in 1.0.
- fontdue parses every glyph a font maps when it loads it (about 50 ms for a full font), so the default theme embeds subsets of Inter and Noto Sans Mono cut to the characters a boot menu shows, with their GPOS kerning folded into a `kern` table; `cargo xtask fonts` makes them (`assets/fonts`, OFL).
- fontdue trusts more of a font than a file from the ESP deserves: it decodes the full name as UTF-16 without checks, and its rasteriser indexes its buffer unchecked with `f32` arithmetic that loses precision on huge glyphs. `catnip-ui` refuses a font with a broken full name, and leaves out (draws as nothing) any glyph whose box, offset or cell count is far beyond its size, before fontdue rasterises it.
- An embedded bitmap font in the binary is used when a theme's font fails to load: a PSF2 font rasterised from the Noto Sans Mono subset (OFL).

### Scaling

Themes use logical pixels. `display.scale = "auto"` picks 1 up to 1200 physical pixels tall, 1.5 up to 1800, and 2 above that; any number overrides it. Fonts are rasterised at the scaled size, so text stays sharp on HiDPI panels.

### Performance targets

| Measure | Target |
| --- | --- |
| Firmware handoff → first frame | under 300 ms in QEMU/OVMF, under 500 ms on hardware |
| Key press → updated frame | under 16 ms |
| Hidden menu, timeout 0 → `StartImage` | under 50 ms, with no graphics but the handoff frame |
| `catnipx64.efi` size | under 2 MiB |

Animations are out of 1.0, except a countdown bar. Later, an optional fade with a fixed frame budget, switched off by `display.animations = false`.

## Theme engine

A theme is a folder holding `theme.toml` and its assets: a palette, a background, fonts, and a list of widgets placed on the screen. The GRUB-like list and the rEFInd-like icon grid are two values of one key, the menu widget's `style`.

### Theme folder

```text
themes/midnight/
├── theme.toml
├── background.png
├── logo.png
├── fonts/Inter-Regular.ttf
├── fonts/Inter-Bold.ttf
├── fonts/JetBrainsMono-Regular.ttf
├── icons/arch.png          # optional: overrides the shared icon set
└── preview.png             # optional: shown by `catnipctl theme list`
```

### Values

- **Colours**: `#RGB`, `#RRGGBB`, `#RRGGBBAA`, `transparent`, a palette reference `$accent`, or a reference with opacity `$accent/40` (40 %).
- **Gradients**: `{ linear = ["$surface", "$bg"], angle = 90 }`.
- **Lengths**: an integer is logical pixels (multiplied by the display scale); `"50%"` is a share of the parent, which in 1.0 is always the screen; `"auto"` is the content's own size.
- **Anchors**: `top-left`, `top`, `top-right`, `left`, `center`, `right`, `bottom-left`, `bottom`, `bottom-right`.
- **Templates** in text: `{selected.title}`, `{selected.subtitle}`, `{selected.os}`, `{selected.id}`, `{default.title}`, `{seconds}`, `{time}`, `{date}`, `{entries.count}`, `{secureboot}`, `{firmware.vendor}`, `{catnip.version}`; `{{` and `}}` for braces.
- **Lengths** may also subtract pixels from a share: `"100% - 96"`. Built-in assets are named with `@`: `@logo`, `@sans`, `@sans-bold`, `@mono`, `@bitmap`.

### Example: an icon grid (rEFInd style)

```toml
[theme]
name = "Midnight Grid"
format = 1                     # theme format version
extends = "default-grid"       # optional: inherit everything not set here

[palette]
bg      = "#11111b"
surface = "#1e1e2e"
text    = "#cdd6f4"
muted   = "#7f849c"
accent  = "#f5c2e7"

[background]
color = "$bg"                  # shown under the image, or alone
image = "background.png"
fit = "cover"
overlay = "$bg/50"             # tint for text contrast

[fonts]
body  = { file = "fonts/Inter-Regular.ttf", size = 18 }
title = { file = "fonts/Inter-Bold.ttf", size = 28 }
mono  = { file = "fonts/JetBrainsMono-Regular.ttf", size = 16 }   # editor

[[widget]]
type = "image"
file = "logo.png"
anchor = "top"
offset = [0, 64]

[[widget]]
type = "menu"
source = "entries"
style = "grid"                 # list | grid | carousel
anchor = "center"
size = ["80%", 240]
columns = "auto"               # wrap into rows when needed
[widget.item]
icon_size = 128
label = "below"                # below | right | hidden | selected-only
spacing = 32
padding = 16
[widget.item.normal]
text = "$muted"
[widget.item.selected]
background = "$surface/80"
border = { width = 2, color = "$accent", radius = 16 }
text = "$text"
icon_scale = 1.1

[[widget]]
type = "menu"
source = "tools"               # firmware setup, reboot, shutdown
style = "grid"
anchor = "bottom"
offset = [0, -120]
size = ["auto", 64]
[widget.item]
icon_size = 40
label = "hidden"

[[widget]]
type = "label"
text = "{selected.title}  ·  {selected.subtitle}"
font = "title"
color = "$text"
anchor = "center"
offset = [0, 170]

[[widget]]
type = "countdown"
format = "Booting in {seconds}s"
anchor = "bottom"
offset = [0, -64]
color = "$muted"

[[widget]]
type = "hints"
anchor = "bottom"
offset = [0, -28]
color = "$muted"
```

### Example: a text list (GRUB style)

Only the menu widget changes; palette, fonts and the other widgets can stay the same.

```toml
[[widget]]
type = "menu"
source = "entries"
style = "list"
anchor = "left"
offset = [96, 0]
size = [640, "60%"]
[widget.item]
height = 44
icon_size = 24                 # 0 = no icons
label = "right"
padding = 12
[widget.item.selected]
background = "$accent"
text = "$bg"
border = { radius = 8 }
[widget.scrollbar]
visible = "auto"
color = "$muted/40"
```

### Widgets in 1.0

| Widget | Purpose | Main keys |
| --- | --- | --- |
| `menu` | Entries (`source = "entries"`) or built-in tools (`source = "tools"`) | `style`, `columns`, `item.*`, `item.normal`, `item.selected`, `item.disabled`, `badge.*`, `scrollbar.*` |
| `label` | Fixed or templated text | `text`, `font`, `color`, `align`, `max_width` |
| `image` | Logo or decoration | `file`, `size`, `opacity` |
| `rect` | Panels, separators | `fill`, `border`, `radius` |
| `countdown` | Timeout as text or a bar | `format`, `bar.*` |
| `clock` | Time from the firmware clock | `format` |
| `hints` | Key legend built from the active bindings | `keys`, `separator` |
| `details` | Selected entry's kernel, version, command line | `fields`, `font` |
| `snapshots` | Snapshot list, as a card over the dimmed menu or a placed panel | `style` (`overlay` or `panel`), `date_format`, `font`, `color`, `background`, `border`, `padding`, `row.selected`, `row.disabled` |
| `message` | Error and warning banner | colours per level |

A theme without a `menu` widget is invalid. Widgets draw in file order, so later ones sit on top.

### Layout

1. Screen size in logical pixels = physical size / scale.
2. Each widget resolves its size: pixels, percentage of the screen, or measured content for `auto`.
3. Position = the anchor point on the screen + `offset` − the same anchor point on the widget. So `anchor = "bottom"` centres it horizontally and sits it on the bottom edge.
4. Rectangles are clamped to the screen; overflow is logged as a warning.
5. Each menu then lays out its items inside its own rectangle.

Layout runs once at theme load and again on a mode change, so its cost does not matter.

### Menu styles in code

Each style implements one trait, so a new style is a code change that every existing theme can use at once:

```rust
pub trait MenuLayout {
    /// The items' rectangles for content `width` pixels wide.
    fn arrange(&self, slots: &[Slot], width: i32) -> Arrangement;
    /// The slot an arrow moves to from `from`, or `None` at an edge.
    fn navigate(&self, arrangement: &Arrangement, slots: &[Slot], from: usize, dir: Direction) -> Option<usize>;
    /// The content's own width, for `size = "auto"`.
    fn natural_width(&self, slots: &[Slot], max: i32, item_width: &dyn Fn(usize) -> i32) -> i32;
}
```

Scrolling is the widget's, not the style's: it keeps the selected item inside its view. At an edge (`None`), the GUI moves focus to the nearest item of another menu in that direction.

- `list`: vertical rows that scroll; ↑ ↓ move.
- `grid`: tiles in a row that wrap when `columns` is set; arrows move in two dimensions.
- `carousel` (after 1.0): one large selected item in the centre, neighbours smaller and faded; ← → move.
- With two menus on screen (entries and tools), ↓ from the bottom row of one moves focus to the other.

### Inheritance and overrides

- `extends = "<theme>"` loads the parent first and merges this file over it, key by key. Arrays of widgets are replaced whole, not merged, so ordering stays predictable.
- `[theme_overrides]` in `catnip.toml` merges last, so a user can recolour a packaged theme without copying it.

### Failure and fallback

- Missing image: the widget is skipped and a warning is logged.
- Missing font: the embedded bitmap font is used.
- Invalid `theme.toml`: the embedded default theme, compiled into the binary, is used, with a banner.

### Previewing

`catnip-preview` renders a theme on the Linux desktop with the same `catnip-ui` code and a fixture list of entries and snapshots. It reloads on save and switches between 1366 × 768, 1920 × 1080 and 3840 × 2160. `--screenshot out.png` exports a frame for CI and for the theme gallery. Theme authors should never need to reboot to see a change.

## Input and the event loop

The menu is a single-threaded loop that sleeps in `WaitForEvent` on two events, a key press and a 100 ms periodic timer, so it uses no CPU while idle. All logic lives in a state machine in `catnip-core`; the loop only feeds it events and draws what changed.

```rust
loop {
    let event = platform.wait(&[key_event, tick_event]);     // BS->WaitForEvent
    let actions = match event {
        Event::Key(k) => state.on_key(k, &bindings),
        Event::Tick   => state.on_tick(),                   // countdown, clock
    };
    let dirty = ui.apply(&state, &actions);
    renderer.present(&dirty);
    if let Some(Outcome::Boot(entry, cmdline)) = state.take_outcome() {
        return boot(entry, cmdline);                        // returns only on failure
    }
}
```

### States

The states are `Menu`, `SnapshotList`, `Editor`, `PasswordPrompt`, `LogViewer` and `ErrorDialog`. Each state owns its key handling. Esc always goes back one level, and from `Menu` it only stops the countdown.

### Default keys

| Key | Action |
| --- | --- |
| Arrows | Move (direction depends on the menu style) |
| Enter | Boot the selected entry |
| `e` | Edit the command line |
| `s` or Tab | Open the snapshots of the selected entry |
| `d` | Make the selected entry the default (`LoaderEntryDefault`) |
| `l` or F12 | Log viewer |
| F1 or `h` | Help overlay |
| Esc | Back; on the main menu, stop the countdown |
| An entry's `hotkey` | Boot that entry directly |

Every binding can be remapped in `[keys]`. The `hints` widget is generated from the active bindings, so the on-screen help is never wrong.

### Timeout and hidden menu

- Any key cancels the countdown.
- With `menu = "hidden"`, Catnip checks for a key press (Space, Esc, Shift if the firmware reports it) during a short grace period (`hidden_grace_ms`, default 300). With none, it boots the default without initialising graphics.
- `LoaderConfigTimeoutOneShot`, set by `systemctl reboot --boot-loader-menu=<seconds>`, forces the menu once.
- The countdown uses timer ticks, not the real-time clock, which is unreliable on some boards. The `clock` widget reads `GetTime` once per second.

### Keyboard quirks

- Prefer `SimpleTextInputEx` for modifiers; fall back to `SimpleTextInput`, as described in the editor section.
- Some firmware with "fast boot" enabled does not connect USB keyboards. If no input device exists, `input.connect_all = true` makes Catnip call `ConnectController` recursively on all handles, at a cost of a few hundred milliseconds.
- Without any keyboard, the countdown still boots the default, so a headless machine is never stuck.

### Mouse and touch (after 1.0)

`EFI_ABSOLUTE_POINTER_PROTOCOL` and `EFI_SIMPLE_POINTER_PROTOCOL` can drive a cursor and clicks on menu items. Widgets already know their rectangles, so hit-testing is cheap to add later.

## Persistence and the Boot Loader Interface

Catnip stores state only in EFI variables and implements the systemd Boot Loader Interface, so `bootctl`, `systemctl reboot --boot-loader-entry=`, `systemd-analyze` and `systemd-bless-boot` work with it unchanged. The Boot Loader Interface variables live under vendor GUID `4a67b082-0a4c-41cf-b6c7-440b29bb8c4f`.

### Boot Loader Interface variables

| Variable | Direction | Purpose |
| --- | --- | --- |
| `LoaderInfo` | Catnip sets | Name and version, e.g. `Catnip 0.4.0` |
| `LoaderFirmwareInfo`, `LoaderFirmwareType` | Catnip sets | Firmware vendor and revision, `UEFI 2.x` |
| `LoaderDevicePartUUID` | Catnip sets | ESP PARTUUID; systemd uses it to find and mount the ESP |
| `LoaderImageIdentifier` | Catnip sets | Path of `catnipx64.efi` on the ESP |
| `LoaderTimeInitUSec`, `LoaderTimeMenuUSec`, `LoaderTimeExecUSec` | Catnip sets | Timings shown by `systemd-analyze` |
| `LoaderEntries` | Catnip sets | All entry ids, so `bootctl list` can show them |
| `LoaderEntrySelected` | Catnip sets | Id of the entry being booted |
| `LoaderEntryDefault` | OS sets, Catnip reads | Default entry (`bootctl set-default`, or the `d` key) |
| `LoaderEntryOneShot` | OS sets, Catnip reads then deletes | Boot this entry once (`systemctl reboot --boot-loader-entry=`) |
| `LoaderConfigTimeout`, `LoaderConfigTimeoutOneShot` | OS sets, Catnip reads | Timeout overrides |
| `LoaderEntryLastBooted` | Catnip reads and writes | Backs `default = "@saved"` |
| `LoaderFeatures` | Catnip sets | Bitmask of the features Catnip actually implements; set only real ones |

The timing values need a monotonic microsecond clock. Calibrate the CPU timestamp counter against `BS->Stall` at startup, as systemd-boot does.

### Default entry resolution

First match wins: `LoaderEntryOneShot` → `LoaderEntryDefault` → `boot.default` in `catnip.toml` (with `@saved` meaning `LoaderEntryLastBooted`) → the first entry that is not marked `BadBoot`.

### Catnip's own variables

Catnip's vendor GUID is `fc5bb4a2-d358-4229-b701-c4f8d1c51ee2` (generated with `uuidgen -r`); it must never change.

- `CatnipOverrides`: saved command-line edits (see the editor section).
- `CatnipVersion`: last version that ran, used to show a "what's new" hint once.

Write rules: write only when a value changes, never in a loop, and keep the total under 8 KiB. NVRAM is small, some firmware handles a full store badly, and flash wears out.

### Boot counting

Catnip supports systemd's Automatic Boot Assessment, which pairs well with snapshots.

1. An entry file named `arch+3-0.conf` has 3 tries left and 0 failures.
2. Before booting it, Catnip renames it to `arch+2-1.conf`. This rename is the only file write Catnip ever does, and it is opt-in (`boot.counting = true`).
3. If the system reaches `boot-complete.target`, `systemd-bless-boot` renames it to `arch.conf`.
4. After three failed boots it becomes `arch+0-3.conf`; Catnip sorts it last and the next good entry becomes the default.

With snapshots, a broken update therefore falls back on its own, and the snapshot taken before the update is one key away.

## Security

Catnip supports Secure Boot by being signed itself and by booting only images that the firmware or shim verifies. Everything an attacker can change on the unsigned ESP (config, themes, manifest, command lines) is treated as untrusted input.

### Threat model

- **Someone with physical access** can edit the ESP from another OS. Secure Boot stops them from swapping binaries, but not from changing `catnip.toml`.
- **A malicious theme** (crafted PNG, TTF or TOML) could target the parsers. Rust's memory safety plus fuzzing of every parser is the defence. A panic must show an error and offer a reboot, never hang.
- **Out of scope**: an attacker who can already write firmware variables from a running OS as root.

### Secure Boot paths

1. **Own keys with sbctl** (the first path to document): enroll your own keys, then sign `catnipx64.efi`, kernels and UKIs. `catnipctl` calls `sbctl sign` from its hooks.
2. **shim + MOK**: shim loads Catnip, and Catnip verifies kernels through shim's protocol. shim refuses binaries without SBAT metadata, so the build adds a `.sbat` PE section from day one. Getting a Microsoft-signed shim with Catnip's own certificate means going through shim review, which is a long process; until then, users enroll a MOK.

Under Secure Boot, `LoadImage` checks `db`/`dbx` automatically, including for images loaded from a memory buffer.

How it is built (M8):

- `catnipctl install` and `update` sign the copy they write with `sbctl sign` when sbctl has keys (`--sign` makes it mandatory, `--no-sign` skips it), on a temporary file renamed into place, so the ESP never holds an unsigned Catnip on a machine that needs a signed one. `update` compares Authenticode hashes, which leave the signature out.
- The `.sbat` section is a `#[link_section]` static (`crates/catnip-efi/src/sbat.rs`): the SBAT header, `catnip,<generation>,Catnip,catnip,<version>,<url>`, and a distribution's line from `CATNIP_SBAT_VENDOR` at build time. `cargo xtask build` fails without it.
- Behind shim 16 and later, which installs `SHIM_IMAGE_LOADER` and replaces `LoadImage`, Catnip has nothing to do. Behind an older shim (`SHIM_LOCK` only), Catnip hooks the firmware's Security and Security2 architectural protocols around its own `LoadImage` calls: the firmware's handler runs first (so its verification and its PCR 4 measurement always happen), and only when it refuses does shim's `Verify` get the buffer. Catnip also sets `ShimRetainProtocol`. `catnipctl install --shim FILE` installs shim and MokManager next to Catnip and points the NVRAM entry at shim, with Catnip's path as its load option.

### Policy under Secure Boot

`secure_boot.policy` in `catnip.toml` sets what is allowed when Secure Boot is on:

| Policy | Entries allowed | Editor | EFI drivers |
| --- | --- | --- | --- |
| `strict` | UKIs and signed EFI applications only | Off | Signed only |
| `relaxed` (default) | Signed kernels with any initrd and command line | Per `editor.mode` | Signed only |

The gap in `relaxed` is the classic one: the kernel is signed, but the initrd and command line are not. UKIs close it by signing all three together. The docs should recommend UKIs to anyone who cares about verified boot.

### TPM measurements (M8)

- Measure what Catnip feeds the OS into TPM PCRs through `EFI_TCG2_PROTOCOL.HashLogExtendEvent`: the command line actually used, and the config file.
- Choose PCRs following the UAPI Linux TPM PCR Registry so `systemd-cryptenroll` policies behave as on systemd-boot. The kernel stub measures initrds served through LoadFile2 itself.
- As built: `catnip.toml`, as read, goes into PCR 5 (boot loader configuration) before anything acts on it; the command line handed to a Linux kernel or an EFI application, as the UTF-16 string with its NUL that goes into `LoadOptions`, goes into PCR 12, as systemd-boot does for Type #1 entries. Both are `EV_IPL` events, described by the path and by the string. UKIs are left to their stub (PCRs 11 and 12), images to the firmware (PCR 4). `LoaderTpm2ActivePcrBanks` publishes the active banks; without a TPM nothing is measured.
- The payoff: a disk sealed to these PCRs unlocks automatically only when nobody tampered with the command line.

### Hygiene

- `unsafe` stays in `catnip-efi` and the blit path; every block carries a `// SAFETY:` note.
- Every file read has a size limit before allocating.
- Passwords are never logged, and the password prompt never echoes characters.
- Release binaries are built reproducibly in CI, and checksums are published with each release.

## Robustness and fallbacks

The rule is that Catnip always reaches a usable menu, or boots the default, whatever is broken around it. Each subsystem returns a `Result` with a diagnostic, and the caller picks the next fallback instead of giving up.

| What fails | What Catnip does |
| --- | --- |
| `catnip.toml` missing | Built-in defaults plus auto-discovered entries |
| `catnip.toml` invalid | Safe mode: defaults, discovered entries, banner with line and column |
| Theme missing or invalid | Embedded default theme, banner |
| A font fails to load | Embedded bitmap font |
| An image fails to load | That widget is skipped; background falls back to its colour |
| No GOP, or mode set fails | Text-mode UI |
| Out of memory while loading assets | Images dropped, text UI kept |
| `snapshots.toml` invalid | `snapshots.toml.bak`; failing that, no snapshots plus a banner |
| No entries found | Firmware setup, reboot, EFI shell if present, and the log |
| Kernel fails to load or `StartImage` returns | Error dialog with the EFI status and path, then back to the menu |
| No keyboard | Countdown still boots the default |
| Rust panic | Panic handler prints the message on screen and serial, waits for a key, reboots |

### Logging

- A 64 KiB in-memory ring buffer receives every log line, with a timestamp and a level.
- `l` or F12 opens it in the UI. With `debug.serial = true` it is also mirrored to the serial port.
- Writing it to `/EFI/catnip/catnip.log` is opt-in (`debug.log_file = true`), because firmware FAT writes are the riskiest thing a bootloader can do.
- Under QEMU, the integration tests read the serial log (see [Testing strategy](#testing-strategy)).

### Watchdog

UEFI arms a 5-minute watchdog before starting a boot application. Catnip disables it while the menu waits for the user and re-arms it just before `StartImage`.

## Tooling

Three programs surround the bootloader: `catnipctl` manages it from Linux, `catnip-preview` shows themes on the desktop, and `xtask` builds and runs everything in QEMU. `catnipctl` reuses `catnip-core`'s parsers, so Linux and the bootloader can never disagree about what a file means.

### catnipctl

| Command | What it does |
| --- | --- |
| `catnipctl install [--esp PATH] [--removable]` | Copies the binary and default themes, creates an NVRAM boot entry through efivarfs; `--removable` also writes `/EFI/BOOT/BOOTX64.EFI` |
| `catnipctl update` | Replaces the binary when the packaged one is newer; run by the package hook |
| `catnipctl status` | ESP path, Secure Boot state, Boot Loader Interface variables, entries as Catnip will see them |
| `catnipctl check` | Parses config, theme and manifest with the bootloader's own parser and prints every diagnostic |
| `catnipctl entries list \| set-default ID \| oneshot ID` | Manages `LoaderEntryDefault` and `LoaderEntryOneShot` |
| `catnipctl theme list \| apply NAME \| preview NAME` | Installs, switches and previews themes |
| `catnipctl snapshots sync \| capture \| list \| gc` | Rebuilds the manifest and kernel store; copies the current kernels into the store before a snapshot or update; prints the list; removes unreferenced files |
| `catnipctl overrides list \| clear \| promote ID` | Manages command-line edits saved from the menu |
| `catnipctl rollback NUMBER` | Makes a snapshot the root again (renaming subvolumes, or `snapper rollback` on the default-subvolume layout), restores its kernel, and resyncs snapshots |
| `catnipctl doctor` | Checks ESP free space, store size, missing files, the overlay hook in the initramfs, Secure Boot keys |
| `catnipctl handoff [--esp DIR]` | Prints the [handoff frame](#handoff) of the next boot, and the files of its picture with their SHA-256, as TOML |

Install safety: `install` adds Catnip as an extra NVRAM entry at the end of the boot order, so the current bootloader stays first; `--bootnext` boots Catnip once, and `--set-first` makes it the default.

### Hooks

- pacman hook on the `catnip-boot` package → `catnipctl update`.
- pacman hooks on kernel and initramfs changes (`packaging/pacman`): `00-catnip-capture.hook` before the transaction → `catnipctl snapshots capture`, so the store holds what snap-pac's pre snapshot will need; `95-catnip-sync.hook` after the initramfs is rebuilt → `catnipctl snapshots sync`.
- snapper: a plugin (`packaging/snapper/50-catnip`, installed in `/usr/lib/snapper/plugins/`) captures before each snapshot of `/` and starts `catnip-snapshots-sync.service` after a create, delete or rollback; `catnip-snapshots-sync.path` watching `/.snapshots` is the fallback.
- Timeshift: a copy of the `.path` unit with `PathChanged=` on its snapshot directory.

### catnip-preview

- A desktop window (`minifb`, loading X11 or Wayland at run time) that drives `catnip-ui`'s `Gui` and `catnip-core`'s `Menu` directly, over fixture entries from a TOML file; drawing needs no `Platform`. The fixtures may carry a snapshot manifest's `[[group]]` and `[[snapshot]]` tables, which attach as at boot.
- Hot reload on file change, keyboard navigation, resolution and scale presets.
- `--screenshot out.png` renders one frame headless, for CI golden tests and the theme gallery.
- `--handoff MODE` draws the [handoff frame](#handoff) instead, with `--variable FILE` for the bytes of `CatnipHandoff`, and `--bgrt FILE`, `--bgrt-at X,Y` and `--firmware-size WxH` standing in for the firmware's logo and mode.

### xtask

- `cargo xtask build [--release] [--arch x86_64|aarch64]`
- `cargo xtask run`: builds a FAT ESP image (with the `fatfs` crate, no root needed) and starts QEMU with OVMF and serial on stdio.
- `cargo xtask run --secureboot`: OVMF with test keys enrolled, binary signed with those keys. The key comes from `openssl`; the Authenticode signature and the enrolled variable store are built by xtask itself (`xtask/src/secureboot.rs`), so no sbsigntools or virt-firmware is needed.
- `cargo xtask release [--check]`: both bootloaders and `catnipctl`, reproducibly, with `SHA256SUMS`; `--check` builds twice and compares.
- `cargo xtask disk`: builds a test disk with a btrfs root and snapper snapshots for snapshot tests.
- `cargo xtask test`: unit, golden-image and QEMU integration tests.

### Packaging

- First an AUR package `catnip-boot-git`, then tagged `catnip-boot` releases (`packaging/aur/catnip-boot`, from the tag's tarball; the release page carries the reproducible binaries and their checksums). Both build for x86_64 and aarch64.
- Files: `/usr/lib/catnip/catnipx64.efi`, `/usr/share/catnip/themes/`, `/usr/bin/catnipctl`, the pacman hooks, the mkinitcpio hook and the dracut module.
- Packages never touch the ESP; only `catnipctl install` and `update` do.

## Testing strategy

Most bugs should be caught on the host in milliseconds, a smaller set in QEMU in seconds, and only firmware quirks on real hardware. That ordering is why the Platform trait and the `no_std` core crates exist.

| Layer | Runs | Covers | Tools |
| --- | --- | --- | --- |
| Unit tests | Host, every commit | TOML subset, BLS and manifest parsing, version sort, line editor, layout maths, templates | `cargo test`, `proptest` |
| Fuzzing | Host, nightly CI | Every parser: TOML, BLS, PE sections, image decoders, font loading | `cargo-fuzz` |
| Golden images | Host, every commit | Bundled themes rendered at 3 resolutions with fixture entries, compared to stored PNGs with a small tolerance | `catnip-preview --screenshot` |
| QEMU integration | CI, every commit | Real boot paths: menu, editor, chainload, Linux with cmdline + initrd, snapshots, Secure Boot | `cargo xtask test`, OVMF, QMP |
| Real hardware | Before each release | Firmware quirks: input, GOP, NVRAM, timers | A list of tested machines |

### QEMU integration tests

- With `debug.test_events = true`, Catnip prints machine-readable lines to serial, such as `CATNIP:EVENT boot id=arch`. Tests assert on these lines.
- Input is sent with QMP `send-key`; screens are captured with QMP `screendump` and compared like golden images.
- A tiny test kernel and initramfs print `/proc/cmdline` and the initrd contents to serial, then power off. This proves end to end that edits and initrds reach the kernel.
- Matrix: x86_64 OVMF; x86_64 OVMF with Secure Boot; aarch64 AAVMF; no GOP (`-vga none`); one entry versus many; HiDPI mode.

### Real hardware

- Keep a list of machines and firmware versions, plus a quirks file noting what each needed: [hardware.md](hardware.md) holds both, with the checklist each machine goes through.
- Cover at least a recent laptop, an older UEFI desktop and a HiDPI panel.
- During development, install Catnip as an extra NVRAM entry or on a USB stick. Keep the existing bootloader as the default until M7, and keep a rescue USB at hand.

## Roadmap

Nine milestones take Catnip from an empty workspace to 1.0. Each one ends in something that boots or can be used, and the gate is its definition of done. Catnip boots Linux from M1 and replaces your current bootloader at M7.

| Milestone | Scope | Gate |
| --- | --- | --- |
| M0 · Foundations | Workspace, pinned toolchain, xtask: build, make a FAT ESP image, run QEMU with OVMF | `cargo xtask run` shows text on screen and on serial |
| M1 · First boot | Text menu, hard-coded entries, chainload, Linux EFI stub with cmdline and LoadFile2 initrd | Boots your Arch install in QEMU and on one real machine, as an extra NVRAM entry |
| M2 · Config and discovery | TOML parser, `catnip.toml`, BLS entries, UKIs, Windows, timeout and default, safe mode | No hard-coded entries left; config errors show line and column; parsers fuzzed in CI |
| M3 · Command-line editor | Line editor, preset chips, one-shot boot, typo warnings (did-you-mean, duplicates, PARTUUID) | A broken `root=` is fixed and booted from the menu |
| M4 · Graphics | GOP modes, canvas, dirty-rect compositor, TrueType fonts, PNG, default list theme | First frame within the 300 ms target at native resolution; text mode still works |
| M5 · Theme engine | Widgets and anchors, grid style, icons, theme inheritance, `catnip-preview`, golden-image tests | Switching between list and grid is a one-line change |
| M6 · Snapshots | `catnipctl snapshots sync`, kernel store, manifest, snapshot submenu, overlay initramfs hook | Boot a snapper snapshot taken before `pacman -Syu`, then roll back to it |
| **M7 · Daily driver** | Boot Loader Interface, `@saved`, one-shot, boot counting, overrides, installer, AUR package | **Catnip replaces the current bootloader on your own machine** |
| M8 · Hardening and 1.0 | Secure Boot (sbctl, shim, SBAT), editor lockdown, TPM measurements, aarch64, hardware tests | 1.0 release; every machine in the test list boots |

M1 boots a real system early, which keeps the project motivating; M7 is the point to make Catnip the machine's default. Until then, it stays an extra boot entry next to the current bootloader.

## Risks and open questions

The biggest risks are firmware quirks on real hardware and scope creep in the theme engine; both are contained by fallbacks and a fixed 1.0 widget set.

| Risk | Effect | Mitigation |
| --- | --- | --- |
| Firmware quirks (slow `Blt`, missing `SimpleTextInputEx`, broken GOP modes) | Glitches or no input on some machines | Text-mode fallback, quirk flags in config, hardware test list |
| Losing the only way to boot during development | Machine does not boot | Extra NVRAM entry, existing loader kept as default, rescue USB |
| ESP too small for the snapshot store | Older snapshots dropped from the menu | Content-addressed dedup, size budget, `gc`, XBOOTLDR partition |
| Missing `no_std` crates (PNG, fonts) | More code to write | Evaluate in M0; QOI/BMP and the bitmap font as fallbacks |
| Theme engine growing into a CSS engine | Never ships | Fixed widget set and anchors in 1.0; containers only after |
| Secure Boot distribution | Users must enroll keys themselves | Document the sbctl path first; shim review later |
| NVRAM wear or a full variable store | Firmware misbehaves | Write only on change, 8 KiB budget |

## References

This design was written from general knowledge, not checked page by page against these sources; confirm GUIDs, bit values and kernel version numbers against them before coding.

**Specifications**

- [UEFI specifications](https://uefi.org/specifications)
- [Boot Loader Specification](https://uapi-group.org/specifications/specs/boot_loader_specification/)
- [Unified Kernel Image specification](https://uapi-group.org/specifications/specs/unified_kernel_image/)
- [Linux TPM PCR Registry](https://uapi-group.org/specifications/specs/linux_tpm_pcr_registry/)
- [systemd Boot Loader Interface](https://systemd.io/BOOT_LOADER_INTERFACE/)
- [systemd Automatic Boot Assessment](https://systemd.io/AUTOMATIC_BOOT_ASSESSMENT/)
- [Linux EFI stub documentation](https://docs.kernel.org/admin-guide/efi-stub.html)
- [shim SBAT documentation](https://github.com/rhboot/shim/blob/main/SBAT.md)

**Libraries and tools**

- [uefi-rs](https://github.com/rust-osdev/uefi-rs) and [its book](https://rust-osdev.github.io/uefi-rs/)
- [fontdue](https://github.com/mooman219/fontdue)
- [minipng](https://github.com/pommicket/minipng)
- [EDK2 / OVMF](https://github.com/tianocore/edk2)
- [efifs EFI filesystem drivers](https://efi.akeo.ie/)
- [sbctl](https://github.com/Foxboron/sbctl)

**Prior art worth reading** (read for ideas; mind the licenses before copying)

- [systemd-boot](https://github.com/systemd/systemd/tree/main/src/boot)
- [rEFInd](https://www.rodsbooks.com/refind/)
- [GRUB developer manual, including the theme format](https://www.gnu.org/software/grub/manual/grub-dev/)
- [grub-btrfs](https://github.com/Antynea/grub-btrfs)
