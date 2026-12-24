# TV compatibility

Native Stash starts on **webOS 4.0 and newer**. This page lists what people have actually tried on
real sets, so you can see whether yours, or one like it, has been seen working. A model that is
not here has not been reported yet, not shown to fail. See
[Will it work on my TV?](../README.md#will-it-work-on-my-tv) for the short version.

If you try Native Stash on a TV that is not listed, or on one that is but with a different result,
please [send a compatibility report](https://github.com/pustal/native-stash-webos/issues/new?template=compatibility-report.yml).
It takes a few minutes and is how this table grows.

## What the columns mean

- **Result** is what the report says in plain words. *Works* means the person used the app normally
  (sign-in, browsing and playback) with no problem they could see. It is never a claim about
  every file or every audio format.
- **Checked by** is *maintainer* when the project owner tried it on their own set, and *user report*
  when someone else did. A user report is taken as written; we cannot test those sets.
- **Open problems** link to the issue that tracks them. They are what was seen when the report was
  written and may be fixed in a later release.

## Reports

| TV | webOS | Result | Checked by | Open problems |
|---|---|---|---|---|
| LG OLED C1 (2021) | 6.5.3 | Works: sign-in, browsing and playback; TrueHD converted to AC-3 for a receiver | maintainer (reference set) | AV1 is always transcoded ([#74](https://github.com/pustal/native-stash-webos/issues/74)) |
| LG 49UK6470PLC (2018) | 4.4.0 | Works: launch, browsing, responsiveness and playback all smooth | user report ([#120](https://github.com/pustal/native-stash-webos/issues/120)) | none reported |
| LG UK6200PLA (2018) | 4.4.3 | Works: smooth, described as smoother than other Jellyfin clients | user report ([#99](https://github.com/pustal/native-stash-webos/issues/99)) | DTS and DTS-HD audio is transcoded although the TV lists them as supported ([#99](https://github.com/pustal/native-stash-webos/issues/99)) |
| LG NANO85 (2021), rooted | 6.5.3 | Problem: the library did not load after install | user report ([#66](https://github.com/pustal/native-stash-webos/issues/66)) | waiting for logs ([#66](https://github.com/pustal/native-stash-webos/issues/66)) |
| LG NanoCell (model not stated) | not stated | Problem: AC-3 and E-AC-3 audio is transcoded to AAC, and forcing Direct Play gives no sound | user report ([#80](https://github.com/pustal/native-stash-webos/issues/80)) | [#80](https://github.com/pustal/native-stash-webos/issues/80) |
| LG OLED65C5 (2025) | 11.2 | Problem: crashed once at start-up on release 0.10.0, just after the first frame | automatic crash report ([#69](https://github.com/pustal/native-stash-webos/issues/69)) | [#69](https://github.com/pustal/native-stash-webos/issues/69) |

Rows are in the order reports arrived. Dates and release numbers are in the linked issues, which
stay the source of truth: where a row and its issue disagree, the issue is right.

## Audio to a receiver

Which audio formats reach a receiver depends on the TV generation as well as the receiver. That has
its own page: [Lossless audio](lossless-audio.md).
