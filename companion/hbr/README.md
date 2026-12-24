# Native Stash HBR

A small companion app for **rooted LG webOS 6 TVs** that lets [Native Stash](../../README.md) send
Dolby TrueHD and Atmos, DTS:X and full-rate DTS-HD MA to an AV receiver or soundbar over HDMI eARC.

LG runs an app's audio pass-through as a stereo 192 kHz link. These formats need the link's
8-channel high-bitrate (HBR) mode, which LG never opens to apps. This app installs the `earc_route`
kernel module, which can. While Native Stash plays a lossless track it holds the module's lease
(`/dev/earc_route`) and the module makes LG set up the HBR link; at every other moment the TV's
sound works exactly as before. Without this app, Native Stash still sends DTS and most DTS-HD MA, and
plays TrueHD as Dolby Digital.

Native Stash can also do this itself, on request: with *DTS to receiver* or *Dolby TrueHD to receiver* on, choose
*Settings → Video & playback → Atmos, TrueHD and DTS:X (root) → Download and install*. It downloads
the same files from this repository at a pinned commit, checks their SHA-256 values and runs the same
installer. Either way installs the same thing, and either can remove it.

[dts_restore_plus](https://github.com/josippapez/dts_restore_plus)'s DTS Enabler app, where the module
comes from, ships it with these HBR hooks since 2.86.9, switched off and with no app opt-in ("apps
have to support passthrough themselves"). So this installer is still what switches HBR on for Native
Jelly and puts the lease node in its sandbox. When DTS Enabler's module is already loaded, it uses
that one: it saves and sets only `es_out`, `es_ch` and `es_rate`, never touches DTS Enabler's
`enabled` switch, and **Remove** puts the saved values back.

## Requirements

- An LG TV on **webOS 6** (kernel 4.4), **rooted**, with the **Homebrew Channel**. Built and tested on
  an LG OLED C1 (kernel `4.4.84`, firmware 03.53.45), with a Sony STR-DN1080 and with an LG soundbar
  on eARC. The loader compares the kernel with the one the module was built for and refuses any
  other; the module checks every instruction it changes and refuses to arm on anything unexpected.
  On another TV the app says so and changes nothing.
- Native Stash, installed and opened once (opening it creates the sandbox the lease node goes into).
- If dts_restore_plus's DTS Enabler has loaded its own `earc_route` module, it must be 2.86.9 or later
  (the first with the HBR settings); an older one is refused with that reason.

**The module runs in the TV's kernel. Use it at your own risk.**

## Install and use

1. Build the package (below), then install it like any other homebrew app, for example
   `ares-install io.github.pustal.nativestash.hbr_0.1.0_all.ipk`.
2. Open **Native Stash HBR** and follow its five steps:
   1. **Root**: checked for you.
   2. **Native Stash**: open it once if the app asks you to, then press *Check again*.
   3. **Turn on HBR**: loads the module now and adds it to the Homebrew Channel's startup scripts, so
      it comes back after every restart.
   4. **Sound output**: connect the receiver by HDMI eARC and choose it in *Settings › Sound › Sound
      Out*. Set *Advanced Settings › Digital Sound Output* to **Pass Through**.
   5. **Native Stash setting**: *Settings › Video & playback* › **DTS to receiver** and/or **Dolby TrueHD to receiver** › **On**.

Use the remote's left and right buttons to move between steps, and down to reach a step's buttons.

If you reinstall Native Stash later, open it once and press *Fix it* in step 3.
**Turn off and remove** (step 3) deletes everything the app installed. The module is switched off at
once and unloaded at the next restart.

## How it works

The app is a plain web app with no root of its own. Every action runs
[`nativestash-hbr.sh`](nativestash-hbr.sh) as root through the Homebrew Channel's `exec` service:

| Action | What it does |
|---|---|
| `install APPDIR [KO_SHA256 LOADER_SHA256]` | copies the module, its loader and the script to `/var/lib/webosbrew/nativestash-hbr`, adds `/var/lib/webosbrew/init.d/nativestash-hbr`, then runs `boot`; with the hashes (Native Stash passes them), refuses unless the root-owned copies match |
| `boot` | loads the module (the loader checks the kernel first), sets its HBR parameters, and creates `/dev/earc_route` in the sandboxes of `io.github.pustal.nativestash` and `io.github.pustal.nativestash.debug` |
| `refresh` | creates the sandbox nodes again |
| `remove` | deletes the hook, the files and the nodes, and switches the module off |
| `status` | `key=value` lines the app's steps are drawn from |

## Build

```sh
sh companion/hbr/build.sh    # writes companion/hbr/dist/io.github.pustal.nativestash.hbr_<version>_all.ipk
```

Needs `ares-package`. The script packages the prebuilt `earc_route/out/earc_route-4.4.ko` only if its
SHA-256 matches `earc_route/out/earc_route-4.4.json`, and puts the module's complete source and both
licences in the package. To rebuild the module itself, see [`earc_route/README.md`](earc_route/README.md).

Opened in a desktop browser, `app/index.html` previews its states without a TV: add `#fresh`, `#on`,
`#notopened`, `#noroot` or `#conflict` to the address.

## Licences and credits

- `earc_route/`: **GPL-2.0-only** (`earc_route/LICENSE`, `earc_route/NOTICE`). From
  dts_restore_plus `webos25/kmod`, derived from Glasshouse's native-route and lg-g5-dts, with the
  webOS 6 patch Théo Mathieu (Mokto) wrote for Native Stash (`earc_route/native-stash-webos.patch`).
- The app and `nativestash-hbr.sh`: GPL-3.0-or-later, like the rest of this repository.

Not affiliated with, endorsed by or supported by LG Electronics.
