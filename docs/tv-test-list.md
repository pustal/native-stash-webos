# TV test list

What to try on a real LG TV, release by release. Everything here has run in the
Linux simulator against a test Stash server (v0.32).

Tick an item when it works on the TV (note the TV model and webOS version next to
the release heading). If it fails, open an issue and link it on the item's line.

Items are in the order they are easiest to reach. ★ marks the ones most likely to
behave differently on a TV than in the simulator: hardware video decoding, the
remote's own keys, memory, and the app being suspended and resumed.

## 0.1.0 — first release

TV: · webOS:

- [ ] The ipk installs from the Homebrew Channel or with `ares-install`, and the
      icon (the 3D logo) shows in the launcher.
- [ ] Sign in with the server address only (`192.168.x.x`, no port: 9999 is tried
      first).
- [ ] Sign in with an **API key** (Username empty, key as the password).
- [ ] On a plain `http://` server, the app asks once before sending the key.
- [ ] Home: Continue watching and Recently added rows fill in, with covers.
- [ ] Scenes library: sorting, the letter strip, filters (unwatched, tags, studios).
- [ ] A scene's page: cover, details, rating, studio, performers, tags, markers
      as chapters, More like this.
- [ ] ★ **A scene plays** (direct play of an H.264 MP4).
- [ ] ★ A scene in a format the TV cannot decode (e.g. an AV1 or WMV file) falls
      back to Stash's transcode and plays.
- [ ] ★ Seeking, pausing and the progress bar; markers show as chapters.
- [ ] Stopping part-way saves the resume point in Stash (check in Stash's web
      interface); the scene then appears under Continue watching.
- [ ] Watching to the end raises the play count in Stash.
- [ ] Performers: a performer's page with details and every scene.
- [ ] Favourites: star a performer, studio and tag; they appear under Favourites
      and as favourites in Stash.
- [ ] Search finds scenes, performers, studios and tags.
- [ ] ★ Magic Remote: pointing and clicking works alongside the D-pad.

## 0.2.0 — Play all/Shuffle, every library, password sign-in

TV: · webOS:

- [ ] Sign in with **username and password**; after signing out and in again, the
      app is still signed in with the key (the password is not kept).
- [ ] The Collections tab: Groups, Performers, Studios, Tags, Saved filters.
- [ ] A group, performer, studio, tag and saved filter each open with **Play**,
      **Shuffle** and their scenes in order.
- [ ] Play carries on where you left off (a scene stopped part-way, else the first
      one not yet watched).
- [ ] ★ Scenes then play one after another; **Previous** and **Next** in the
      player.
- [ ] A tag or performer with more than 100 scenes is split into parts
      (*1–100*, *101–200*…) and opens quickly.
- [ ] Markers library: a marker plays its scene **from the marker's moment**.
- [ ] Saved filters: each one lists the scenes Stash's web interface shows for it.

## 0.3.0 — colour buttons, library tasks

TV: · webOS:

- [ ] ★ In the player: **Red** plays the scene from the start.
- [ ] ★ **Yellow** pauses and resumes.
- [ ] ★ **Green** plays the previous scene of the list, **Blue** the next.
- [ ] Settings → Stash server → Library tasks: **Scan**, **Generate**, **Auto tag**
      start on the server; the status line follows the task; **Stop** stops it.
- [ ] **Clean** asks for a second OK before it runs.

## 0.4.0 — galleries and the image viewer

TV: · webOS:

- [ ] Scenes tab → **Galleries**: covers, sorting, the letter strip.
- [ ] A gallery's page shows Play, and no Audio & Subtitles, playback note or
      Add to playlist. No scene page shows Add to playlist either.
- [ ] **Play** opens the image viewer at the first image, shown whole.
- [ ] ★ **Left/Right** move through the gallery without a long wait (the next
      image is fetched ahead).
- [ ] **OK** or **Play** starts the slideshow (an image every 5 seconds); OK,
      Pause or Left/Right stop it.
- [ ] **Back** returns to the gallery's page.
- [ ] ★ A large gallery (hundreds of images, or very large photos) pages through
      without the app slowing down or closing.
- [ ] Search finds galleries.

## 0.5.0 — the PIN lock

TV: · webOS:

- [ ] Settings → PIN lock reads *Off*; **Set a PIN** asks twice, and a different
      second PIN says so and starts again.
- [ ] ★ The remote's **number keys** type digits; the D-pad and OK do too; **Back**
      deletes one.
- [ ] Settings → PIN lock now reads *On*.
- [ ] ★ Close the app (Exit, or from the launcher) and open it: the lock is up
      before anything of the library shows.
- [ ] A wrong PIN says so; five in a row start a 30-second countdown.
- [ ] ★ Point and click the keypad with the **Magic Remote**.
- [ ] ★ Press the TV's Home (or switch to another app) and come back: the lock
      is up again.
- [ ] ★ The same while a scene plays: the lock covers the player, the sound
      stops, and after the PIN the scene is paused where it was.
- [ ] ★ **Back** on the lock screen with nothing typed goes to the TV's Home, and
      coming back shows the lock again.
- [ ] **Change PIN**: the current PIN, then the new one twice; the old PIN no
      longer opens the app.
- [ ] **Turn off**: the current PIN; the app then opens without asking.

## 0.6.0 — editing scenes

TV: · webOS:

- [ ] A scene's page shows the pencil disc after the watched toggle; a gallery's
      and a marker's pages don't.
- [ ] The pencil opens *Edit scene* with the scene's title, date, code, director,
      description, rating, O-count and Organized.
- [ ] ★ **Title**: the TV's keyboard opens with the title in the field; typing,
      Left/Right and the keyboard's backspace work; OK (or the keyboard's Enter)
      saves; Back closes the keyboard, a second Back cancels.
- [ ] **Date**: `2024-02-30` is refused with a message; `2024-02-29` saves; an
      empty date clears it.
- [ ] ★ **Description**: a long text wraps in the box and saves.
- [ ] **Rating** opens on the current rating; choosing another saves and goes back.
- [ ] **O-count** adds one; *Take one off* removes one (and is dimmed at 0).
- [ ] **Organized** turns on and off.
- [ ] Each change shows in Stash's web interface straight away.
- [ ] Closing the editor, the scene's page shows the new rating.
- [ ] The same from a scene opened inside a performer's or tag's page.

## 0.7.0 — a scene's studio, performers and tags; deleting

TV: · webOS:

- [ ] The scene page's rating shows as a gold star and a number (no "TMDB").
- [ ] The editor's Links section shows the studio's name and the number of
      performers and tags.
- [ ] ★ Tags → *Add a tag*: the keyboard opens empty; type part of a name, OK →
      the list of matching tags, the scene's own ticked.
- [ ] Picking one adds it and returns to the Tags page.
- [ ] A name Stash doesn't have offers *Create “name”*, which makes and adds it.
- [ ] OK on a tag in the Tags page removes it.
- [ ] The same for performers.
- [ ] Studio: *Choose a studio* sets it; *No studio* clears it.
- [ ] *Delete scene* asks for a second OK, then closes the editor and leaves the
      scene's page; the file is still on disk (Stash can scan it back in).
- [ ] *Delete scene and its file* deletes the file too.
- [ ] After an edit or a delete, Home's rows show the change.

## 0.8.0 — a scene's markers

TV: · webOS:

- [ ] The editor's Markers row shows how many the scene has; its page lists them
      earliest first, with time, title and tag.
- [ ] *Add a marker*: *Create marker* stays dimmed until there is a time and a tag.
- [ ] ★ Time: typed as `1:30` (or `90`, or `1:02:03`); a time past the end of the
      scene is refused with a message.
- [ ] Tag: found by name (the results page says it sets the marker's tag), or
      created.
- [ ] *Create marker* returns to the list with the new marker in time order.
- [ ] ★ Playing the scene, the new marker is in Chapters at that time.
- [ ] Opening a marker and changing its time, title or tag saves each at once.
- [ ] *Delete marker* asks for a second OK, then removes it.

## 0.9.0 — editing galleries and groups

TV: · webOS:

- [ ] A gallery's page shows the pencil; it opens *Edit gallery* with a
      photographer row and no O-count or markers.
- [ ] Titling a gallery shows on its page after closing the editor.
- [ ] A group's page shows the pencil; *Edit group* has name, aliases and synopsis,
      no performers, Organized or file delete.
- [ ] Changing a group's synopsis shows on its page.
- [ ] A gallery's or group's studio and tags change as a scene's do.
- [ ] *Delete gallery* / *Delete group* ask for a second OK and leave the page.

## 0.10.0 — editing performers, studios and tags

TV: · webOS:

- [ ] A gallery's page says "Gallery" under its cover.
- [ ] A performer's, studio's and tag's collection pages show the pencil.
- [ ] *Edit performer*: gender page opens on the current one; a height of "tall"
      is refused, "172" saves; aliases typed as "A, B" save as two.
- [ ] Favourite turns on and off for a performer, studio and tag, and shows in
      the app's Favourites.
- [ ] *Edit studio*: *Parent studio* sets and clears.
- [ ] *Edit tag*: description saves; there is no rating row.
- [ ] Deleting a performer, studio or tag asks for a second OK; its scenes stay.

## 0.11.0 — scraping

TV: · webOS:

- [ ] *Edit scene* and *Edit gallery* start with *Scrape*; a group's, performer's,
      studio's and tag's editors don't have it.
- [ ] *Scrape* lists your Stash's scrapers (and stash-box servers, for a scene),
      then *From a page URL*.
- [ ] ★ Choosing a scraper shows *Scraping…*, then the review with each change
      switched on; a missing studio, performer or tag says *New in Stash*.
- [ ] Turning a switch off, then *Apply*: back in the editor, that field is
      unchanged and the rest are saved; the scene's page shows them after closing.
- [ ] Back from the review saves nothing.
- [ ] *From a page URL*: the TV keyboard opens; a page your scrapers read is
      scraped; one they don't says so.
- [ ] A stash-box server (if you have one) finds a scene by its fingerprint.

## 0.12.0 — Stash server settings: library folders and transcoding

TV: · webOS:

- [ ] Settings → Stash server has *Server settings*; it shows your library
      folders, the two transcode sizes, hardware acceleration and parallel tasks.
- [ ] Opening a folder checks what it is scanned for; choosing another saves it
      and the server page shows it.
- [ ] ★ *Add a folder* opens next to your first library folder; *Up one folder*
      and opening a folder inside work; *Add this folder* adds it.
- [ ] A folder already in the library says so and can't be added again.
- [ ] *Remove folder* asks for a second OK, then removes it (check in Stash's
      web interface; its files stay on the disk).
- [ ] A transcode size and parallel tasks open on the current value; choosing
      one saves it.
- [ ] Hardware acceleration turns on and off.

## 0.13.0 — plugins

TV: · webOS:

- [ ] Settings → Stash server has *Plugins*; it lists your plugins, On or Off.
- [ ] A plugin's page shows its description, version, tasks and settings.
- [ ] ★ Running one of its tasks says it started; *Library tasks* shows it running.
- [ ] Turning the plugin off dims its tasks; the list then says Off.
- [ ] A yes/no setting switches; a text setting opens the keyboard on its value
      and saves.
- [ ] A number setting refuses letters in the keyboard; a number saves; empty
      clears it.
- [ ] *Reload plugins* still lists them afterwards.

## 0.14.0 — scraper and plugin packages, stash-box servers

TV: · webOS:

- [ ] Settings → Stash server has *Scrapers* and *Stash-box servers*; *Plugins*
      ends with *Install or update plugins*.
- [ ] *Scrapers* shows what is installed and your package sources.
- [ ] ★ Opening the community source lists its scrapers; installing one says
      *Working…*, then *Done.*, and it appears under Installed.
- [ ] It now works when scraping a scene from a site it covers.
- [ ] A package with a newer release says *Update to …*; *Update all* updates.
- [ ] *Remove* asks for a second OK, then removes it.
- [ ] ★ *Add a stash-box server* with your real StashDB API key adds it (the key
      shows as dots); a scene can then be scraped from StashDB.
- [ ] A wrong key is refused with a message; nothing is added.
- [ ] Removing a server asks for a second OK.

## 0.15.0 — username, password and API key

TV: · webOS:

- [ ] Settings → Stash server has *Security*; it says whether Stash asks for a
      password.
- [ ] *Change username and password*: passwords show as dots; a different
      repeat says so and *Save* stays dimmed.
- [ ] ★ Saving keeps the app working; close and reopen it: it opens to Home.
- [ ] ★ *Make a new API key* (second OK): the app keeps working, and after a
      restart still opens to Home. Other apps using the old key stop working.
- [ ] *Remove the password* (second OK): the app keeps working, and after a
      restart still opens; Stash's web page opens without signing in.
- [ ] *Set a username and password* from there brings the password back; the
      app keeps working after a restart.

## 0.16.0 — Identify and task options

TV: · webOS:

- [ ] Library tasks has *Identify* and, at the bottom, *Task options*.
- [ ] Identify with no sources says where to add them.
- [ ] *Scan options* and *Generate options* list Stash's switches in words;
      switching one shows the same in Stash's web interface (Tasks page).
- [ ] *Identify sources*: *Add a source* lists StashDB (if added under
      Stash-box servers) and scrapers; adding puts it at the end, numbered.
- [ ] Opening a source: *Move up* reorders, *Remove* takes it out.
- [ ] ★ With StashDB as a source, *Identify* starts; scenes it knows get their
      details.

## 0.17.0 — the rest of the server settings, GitHub and Ko-fi

TV: · webOS:

- [ ] Settings → About has *GitHub* and *Support on Ko-fi*; each page shows its
      address, and its QR code opens it on a phone.
- [ ] Settings → Stash server has *More server settings*, with eight groups and
      a *Server* section.
- [ ] *Files*: a switch (e.g. *Create galleries from folders*) flips and shows
      the same in Stash's web interface; *File naming hash* opens a list.
- [ ] *Files* → *Gallery extensions*: typed as one line (`zip, cbz, rar`),
      saved in Stash; put it back afterwards.
- [ ] *Previews and sprites*: a number (e.g. *Preview segments*) refuses
      letters and saves a number.
- [ ] *Log settings* → *Log level*: the choice saves; put it back to *Info*.
- [ ] *Show the log*: newest line first; OK shows the whole line.
- [ ] *Database* → *Back up* says where the backup went; *Optimise* asks for a
      second OK.
- [ ] *Check for a newer Stash* names the running version and whether a newer
      one exists.
- [ ] ★ *DLNA* → *Running now* starts DLNA; the TV's own media player (or
      another DLNA player) sees the Stash server. Stop it again.

## 0.17.1 — Stash at home over http

TV: · webOS:

- [ ] ★ Sign in to a Stash server at its home-network `http://` address (e.g.
      `http://192.168.1.222:9999`): allow the unencrypted connection, and the
      sign-in completes with no "not a Stash server" error.
- [ ] Quit and reopen the app: it opens the library without asking again.
- [ ] The same with a password set on the Stash server (username and password,
      or the API key).

## 0.17.2 — the sign-in keyboard and the Magic Remote

TV: · webOS:

- [ ] ★ Sign-in with the Magic Remote: point at *Username* and press OK, then
      move the pointer down across *Password* to the TV's keyboard — the
      keyboard stays up and what you type goes into Username.
- [ ] Point at *Password* and press OK: typing now goes there (as dots).
- [ ] The arrow keys moving off a field still close the keyboard.
- [ ] Under the password field: "No password on your Stash? Leave both fields
      empty."
- [ ] In another language (Settings → Language), the address hint says port
      9999.
- [ ] Search: type with the TV's keyboard, move the pointer across a result —
      the keyboard stays up.

## 0.18.0 — the image cache, Stash v0.30, and Native Jelly installed beside it

TV: · webOS: · Stash:

- [ ] ★ With Native Jelly also installed: sign in, quit and reopen — the
      library opens without signing in again.
- [ ] ★ With Native Jelly also installed: Settings → PIN lock → Set a PIN saves,
      and the app asks for it when reopened.
- [ ] The account menu of a Stash without a password: "Stash · address",
      "No sign-in: this Stash has no password.", no Add user.
- [ ] Stash v0.30: Collections → Groups lists groups; search finds a group by
      name; Home's Recently added groups row is there.
- [ ] Settings → Image cache: the usage line reads sensibly; focus starts on
      the chosen limit (50 MB the first time).
- [ ] Don't store: the usage says nothing is stored; browse, then reopen the
      page — still nothing; the Settings row reads "Not stored".
- [ ] 50 MB again: after browsing, the usage grows; Clear image cache brings it
      back to 0.

## 1.0.0 — from the Homebrew Channel

TV: · webOS: · Stash:

- [ ] With pustal's repository added to the Homebrew Channel
      (`https://pustal.github.io/webos-repo/api/apps.json`), Native Stash is
      listed, with its screenshots, and installs.
- [ ] It is not in the family listing (`.../sfw/api/apps.json`).
- [ ] ★ Play a scene the TV decodes itself, and one it cannot (a transcode):
      both play, seek and resume.
- [ ] The 0.18.0 items still open above (with Native Jelly installed: sign-in
      and PIN kept after a restart).
