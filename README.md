<p align="center"><img src="pkg/icon160.png" width="128" alt="Native Stash icon"></p>

# Native Stash

An unofficial, **native** [Stash](https://github.com/stashapp/stash) client for LG webOS TVs. Its interface is drawn directly on the TV's GPU instead of in a web page, and video goes straight to the TV's own hardware decoder, the same one the built-in apps use.

It is the native sibling of [Stash for webOS](https://github.com/pustal/StashWebOS), the web-app client, and is built on [Native Jelly](https://github.com/sostk/native-jelly), sostk's native Jellyfin client, which is itself built on [PlxNative](https://github.com/GLinnik21/plx-native) by Gleb Linnik. Their player and interface do the heavy lifting; Native Stash teaches them to talk to Stash.

If you enjoy it, please consider [buying me a Ko-fi](https://ko-fi.com/pustal).

## Status

Version 1.0.0 signs in, browses every part of a Stash library (galleries included), plays it, edits scenes, galleries, groups, performers, studios and tags, scrapes scenes and galleries, runs Stash's library tasks (Identify included) and sets their options, changes its library folders, transcoding and plugins, installs scrapers and plugins, manages its stash-box servers, username, password and API key, changes the rest of Stash's own settings (paths, previews, logs, DLNA, the database), keeps its image cache within a limit you choose, and can lock itself with a PIN. It runs on the maintainer's LG TV (webOS 6.4); how it does on other sets, and how well it plays there, isn't known yet, so [reports](https://github.com/pustal/native-stash-webos/issues) are very welcome. Every planned stage is done:

| Stage | What | State |
| --- | --- | --- |
| 1 | Sign-in with an API key, Home rows, the Scenes and Groups libraries, scene pages, performers, search, playback with resume, play count and markers | **0.1.0** |
| 2 | Performer, studio, tag and group pages with Play all and Shuffle, the Markers library, Stash's saved filters, tag and studio filters, favourites, search across everything, username and password sign-in | **0.2.0** |
| 3 | Colour-button shortcuts in the player, Stash's library tasks (Scan, Generate, Auto tag, Clean) | **0.3.0** |
| 4 | Galleries and the image viewer | **0.4.0** |
| 5 | The PIN lock | **0.5.0** |
| 6 | Editing a scene: details, rating, O-count, Organized | **0.6.0** |
| 7 | A scene's studio, performers and tags; deleting a scene | **0.7.0** |
| 8 | A scene's markers | **0.8.0** |
| 9 | Editing galleries and groups | **0.9.0** |
| 10 | Editing performers, studios and tags | **0.10.0** |
| 11 | Scraping scenes and galleries | **0.11.0** |
| 12 | Stash server settings: library folders, transcoding, parallel tasks | **0.12.0** |
| 13 | Plugins: on or off, their settings, their tasks | **0.13.0** |
| 14 | Packages (install, update and remove scrapers and plugins) and stash-box servers | **0.14.0** |
| 15 | Stash server settings: security (username, password, API key) | **0.15.0** |
| 16 | Identify and task options | **0.16.0** |
| 17 | The rest of the server settings (paths, previews, DLNA, logs, database) | **0.17.0** |

It was tested against Stash v0.32 and needs Stash v0.27 or newer (the version that renamed movies to groups).

## Screenshots

Taken in the desktop simulator against a test Stash server; the scene covers are generated artwork.

| | |
| --- | --- |
| ![Home, with a scene in the hero](docs/readme/home.jpg) | ![The Scenes library](docs/readme/scenes.jpg) |
| **Home** | **Scenes** |
| ![A scene's page](docs/readme/detail.jpg) | ![Settings, Stash server section](docs/readme/settings.jpg) |
| **A scene's page** | **Settings: your Stash server** |
| ![More server settings](docs/readme/more.jpg) | ![Settings, About section](docs/readme/about.jpg) |
| **More server settings** | **About, GitHub and Ko-fi** |

## Features

- **Two tabs of libraries**, each switched with the pills under the top bar:
  - **Scenes**: the **Scenes**, **Markers** and **Galleries** libraries.
  - **Collections**: **Groups**, **Performers**, **Studios**, **Tags**, and **Saved filters** when your Stash has any.
- **Home**: Continue watching (scenes with a resume point, last played first) and Recently added scenes, markers, groups and performers.
- **Scenes library**: sorting (title, date added, date, rating, last played, length), the letter strip, and filters for unwatched scenes, **tags** and **studios** (any or all of them).
- **Play all and Shuffle**: every group, performer, studio, tag and saved filter opens as a page with **Play** (carries on where you left off: a scene you stopped part-way, else the first one you haven't watched), **Shuffle**, and its scenes in order. Its scenes then play one after another, with **Previous** and **Next** in the player.
  - A group plays in its own running order, a saved filter in its saved sort, and a performer, studio or tag newest first.
  - Long lists are split into parts of 100 scenes (*1–100*, *101–200*…), so a tag on thousands of scenes opens as quickly as a small one.
- **Markers library**: every marker, newest first, filterable by tag; each one plays its scene **from the marker's moment**.
- **Galleries library**: every gallery with its cover, details, performers, studio and tags. **Play** opens the **image viewer**: each image full screen and whole, **Left/Right** through the gallery, **OK** or **Play** for a slideshow (an image every 5 seconds), **Back** to close. The next image is fetched while you look at the current one.
- **Saved filters**: the scene filters you saved in Stash's web interface, each with Play all and Shuffle. A criterion the app cannot read is left out (and logged) rather than hiding the whole filter.
- **Scene page**: cover, details, date, rating, studio, performers, tags, markers as chapters, and More like this (scenes with the same performers, else the same studio or tags).
- **Performers**: a performer's page shows their details, birth date and country, every scene they are in, and under *Collections* their own entry, which opens their **Play all / Shuffle** page.
- **Favourites**: star a performer, studio or tag (on its page) and it appears under Favourites, and in Stash. Stash has no favourite scenes or groups.
- **Search** covers scenes, galleries, performers, groups, studios, tags and saved filters.
- **Player** (Native Jelly's, unchanged):
  - plays the original file whenever the TV can decode it, so Stash doesn't have to transcode; otherwise it plays one of Stash's transcodes (H.264/AAC), sized to the quality limit in Settings
  - markers appear as chapters
  - **colour buttons**, as in Stash for webOS: **Red** plays the scene from the start, **Green** the previous scene of the list, **Yellow** pauses and resumes, **Blue** plays the next scene
  - saves your resume point and play count back to Stash (see [Progress tracking](#progress-tracking))
- **Library tasks** (Settings → Stash server → Library tasks): **Scan for new files**, **Generate**, **Auto tag** and **Clean** run on your Stash server, with the options saved in Stash's own Tasks page; a status line follows the running task, and **Stop** stops it. Clean asks for a second OK first, because it removes entries from the database.
- **Identify and task options** (Settings → Stash server → Library tasks): **Identify** looks every scene up in Identify's sources (if there are none yet, it says where to add them). **Task options** has **Scan options** and **Generate options** — Stash's own on/off switches for each, saved in Stash as you change them, the same ones its web interface's Tasks page shows — and **Identify sources**: the stash-box servers and scrapers Identify tries, in order. Add one, move one up, or remove one; each source's own options set in the web interface are kept.
- **Server settings** (Settings → Stash server → Server settings): your Stash server's own **library folders** (add one by browsing the server's folders, choose whether it is scanned for videos, images or both, or remove it; its files stay on the disk), the **largest generated** and **largest live transcode** sizes, **hardware acceleration** and **parallel tasks**. Each change is saved in Stash at once, and shared with its web interface.
- **Plugins** (Settings → Stash server → Plugins): every plugin installed in your Stash, on or off. Open one to **turn it on or off**, **run its tasks** (they run on Stash's job queue, so Library tasks shows how they are going) and change **its own settings**: a yes/no setting is a switch, and a number or text is typed on the TV's keyboard (a number setting refuses anything else). **Reload plugins** picks up one added or changed on the server.
- **Scrapers and plugin packages** (Settings → Stash server → Scrapers, and Plugins → Install or update plugins): what is installed, with **Update all** when anything has a newer release; open one to **update** or **remove** it. Under *Install from*, each of Stash's package sources (the community indexes by default) lists what it offers; OK installs one. Stash downloads and sets them up itself, and the page follows the job until it is done.
- **Stash-box servers** (Settings → Stash server → Stash-box servers): the servers, such as StashDB, that scenes are matched against. **Add a stash-box server** has StashDB's name and address filled in; type your API key (drawn as dots, never shown afterwards) and **Add server**, and the server checks the key before it is saved. Open one to **remove** it.
- **Security** (Settings → Stash server → Security): whether Stash asks for a password. **Set a username and password** (or **Change…**): the username, then the new password twice (drawn as dots). **Make a new API key** (the old one stops working) and **Remove the password** (anyone on your network can then open Stash) each ask for a second OK. After each change this TV goes on with what the change left it — it signs in again with the new password, switches to the new key, or carries on without one — and still signs in after a restart. The password is never kept on the TV.
- **More server settings** (Settings → Stash server → More server settings): the rest of your Stash server's own settings, in groups — **Paths**, **Files** (extensions, excluded patterns, file naming hash…), **Previews and sprites**, **Transcoding arguments**, **Log settings**, **Session length**, **DLNA** and **Scraping**. A switch flips, a choice opens a list, and a number, text or simple list (one line, separated by commas) is typed on the TV's keyboard; lists the TV cannot edit safely are dimmed and left to the web interface. Under *Server*: **Show the log** (newest first; OK shows a whole line), **Database** (**Back up**, and **Optimise**, which asks for a second OK) and **Check for a newer Stash**. DLNA can also be started or stopped for now without changing the saved setting.
- **GitHub and Ko-fi** (Settings → About): each opens a page with its address and a QR code to scan with your phone.
- **Editing scenes**: the pencil disc on a scene's page opens its editor. Change the **title, date, studio code, director and description** (typed on the TV's keyboard), the **rating** (half stars), the **O-count** and **Organized**; its **studio, performers and tags** (find one by typing part of its name, or create it when Stash has none of that name; OK on one removes it); its **markers** (add one at a typed time with a title and a tag, change any of them, or delete it); or **delete** the scene, with or without its file (a second OK confirms). Every change is saved to Stash at once, and the scene's page shows it when you close the editor.
- **Editing galleries and groups**: the same pencil on a gallery's or group's page opens its editor. A gallery has a scene's fields with a **photographer** in place of the director, and no O-count or markers. A group has its **name, aliases**, date, director, **synopsis**, rating, studio and tags. Either can be deleted (a gallery with or without its file; a group's scenes stay).
- **Editing performers, studios and tags**: the pencil on a performer's, studio's or tag's collection page opens its editor. A performer has a name, disambiguation, aliases (typed as one line, separated by commas), **gender**, birth and death dates, country, height, details, rating, **favourite** and tags; a studio a name, aliases, details, rating, favourite, **parent studio** and tags; a tag a name, aliases, description and favourite. Each can be deleted; its scenes stay.
- **Scraping**: *Scrape* at the top of a scene's or gallery's editor lists every scraper your Stash has for it, every **stash-box** server (for scenes), and **From a page URL**. What is found opens a **review**: each field it would change is a switch, on at first, and a studio, performer or tag Stash does not have yet is marked *New in Stash*. **Apply** creates those and saves what is still switched on, in one change; nothing is saved before that.
- **PIN lock** (Settings → PIN lock): a 4-digit PIN asked for when the app opens and when it comes back from the background, typed with the remote's number keys or the on-screen keypad. After five wrong PINs it waits 30 seconds. Playback under the lock stays paused until the PIN is typed. Only a salted hash of the PIN is kept, never the digits. It keeps children and guests out; it is not encryption. If you forget the PIN, reinstall the app.
- **Image cache** (Settings → Image cache): how much of the pictures the app shows is kept on the TV's storage, which is small. A storage limit of 25, 50 (recommended, and the default), 100 or 200 MB, or *Don't store* to keep nothing (pictures then download again each time). When the limit is reached the pictures shown longest ago are removed first, and lowering it removes them at once. The page shows how much is stored and how many pictures, and *Clear image cache* removes them all. The same choices as Stash for webOS, the web app.
- **Magic Remote**: point and click works alongside the D-pad.

## Requirements

- An LG TV on **webOS 4.0 (2018) or newer**. Playback has been verified on Native Jelly's development TV (an LG C1, webOS 6); on other models Native Stash is only known to start. Please [report how it goes](https://github.com/pustal/native-stash-webos/issues) on yours.
- A Stash server on your network, v0.27 or newer.

## Install on the TV

No root is needed.

- **Homebrew Channel**: add the repository `https://pustal.github.io/webos-repo/api/apps.json` (Homebrew Channel → Settings → Add repository), then install **Native Stash** from the list. Updates come through the same entry.
- **By hand**: download the `.ipk` from the [latest release](https://github.com/pustal/native-stash-webos/releases/latest) and install it with the [Homebrew Channel](https://github.com/webosbrew/webos-homebrew-channel) or [dev-manager-desktop](https://github.com/webosbrew/dev-manager-desktop) (Developer Mode).

## Signing in

1. Enter your Stash server's address, as you open it in a web browser (for example `192.168.1.20:9999`; without a port, 9999 is tried first).
2. Sign in in one of three ways:
   - your Stash **username and password**;
   - or leave **Username** empty and paste your **API key** (Stash → Settings → Security → API Key) as the password;
   - or, if your Stash has no password, leave both empty.

Native Stash keeps only the API key, never your password. A username and password are sent once, to Stash's own sign-in page; the session Stash answers with is used to read your account's API key, and from then on the app signs in with the key. If your account has never had an API key, one is made for it then, as Stash → Settings → Security → *Generate* would.

If your server uses plain `http://` (most home servers do), the app asks once before it sends a password or key without encryption, as it does for any server.

## Progress tracking

These rules match Stash for webOS and the other Stash TV clients:

- Nothing is saved until you have watched 5 seconds.
- The resume point is saved when you pause, at most every 30 seconds while playing, and when you stop.
- Stopping within the last 30 seconds clears the resume point.
- The play count goes up once per viewing, after Stash's *Minimum play percent* (Stash → Settings → Interface) of the scene has been watched.

## How it works

Native Jelly's screens, stores and player speak Jellyfin: `/Items` queries, `PlaybackInfo` negotiations and `/Sessions` reports, all through one request door (`catalog::Client::jf_send`). Native Stash puts a Stash adapter behind that door ([`rust-modules/src/stash/`](rust-modules/src/stash/)): each request is answered from Stash's GraphQL API in the shape a Jellyfin server would send, and artwork and stream paths are rewritten to Stash's own URLs. Everything above the door keeps working, and keeps its tests, unchanged.

| Stash | Shown in the app as |
| --- | --- |
| scene | a title in the Scenes library |
| gallery | a title in the Galleries library; its Play opens the image viewer |
| scene marker | a title in the Markers library (it starts at the marker), and a chapter in its scene |
| group, performer, studio, tag, saved filter | a series: its scenes are the episodes, in parts of 100 |
| performer | also a person (cast) |
| tag, studio | the two filter menus |

## Building

The build, the simulator and the test tiers are Native Jelly's, renamed; [docs/building.md](docs/building.md) has the whole story. In short:

```sh
make setup-env                                  # the webOS NDK (on x86_64 Linux it is built from source)
rustup toolchain install nightly --component rust-src --component clippy
make FLAVOR=stable RELEASE=1 ipk                # pkg/io.github.pustal.nativestash_<version>_arm.ipk
make check                                      # the host test suite
```

The Stash adapter has its own tests, and contract tests against a real Stash server:

```sh
cd rust-modules
cargo +nightly test --lib stash
STASH_URL=http://<server>:9999 STASH_KEY=<api key> cargo +nightly test --lib stash::live_tests -- --ignored --test-threads=1
```

## Project layout

```
rust-modules/src/stash/   the Stash adapter: GraphQL transport, queries, conversion, the request
                          gateway, media paths and playback reporting (see its mod.rs)
rust-modules/src/         the application, from Native Jelly: screens, stores, player, UI framework
src/                      the C boot shim and the Starfish media seam
locales/                  the interface's text, per language
assets/                   the logo and splash masters, drawn by tools/mkbrand.py
pkg/                      what goes into the .ipk: appinfo.json, icons and splash (tools/mkicons.py), fonts
docs/                     Native Jelly's engineering documents, plus this project's release notes
```

## Licence

Native Stash is licensed under [GPL-3.0-or-later](LICENSE), like Native Jelly and PlxNative it is built on; see [LICENSING.md](LICENSING.md), [TRADEMARKS.md](TRADEMARKS.md) and the [credits](docs/credits.md). Third-party components and their licences are listed in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

Native Stash is not affiliated with, endorsed by, or sponsored by the Stash project, the Native Jelly or PlxNative developers, or LG Electronics.

## Support

Native Stash is free and open source ([github.com/pustal/native-stash-webos](https://github.com/pustal/native-stash-webos)). If it's useful to you, please consider [buying me a Ko-fi](https://ko-fi.com/pustal). Thank you!
