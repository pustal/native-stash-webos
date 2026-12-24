#!/usr/bin/env python3
"""A small Jellyfin REST mock for Native Stash (password + Quick Connect + browse + PlaybackInfo).

Synthetic item ids are 32-hex strings. Titles stay in the closed alphabet (`s` + 8 hex digits)
so committed fixtures remain scrub-free. Serve until Ctrl-C:

    python3 tests/mock_jf.py --port 8096

`--seed N` serves a generated library instead (movie, show, mixed and home video libraries), the
same for the same seed, for the simulator's focus flows (`tests/focusfp.sh --server jf`).
"""
from __future__ import annotations

import argparse
import hashlib
import json
import random
import struct
import threading
import time
import zlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

USER_ID = "a" * 32
SERVER_ID = "b" * 32
TOKEN = "mock-jf-token"
MOVIE_ID = "c" * 32
SHOW_ID = "d" * 32
LIBRARY_ID = "e" * 32
MIXED_ID = "f" * 32
HOME_VIDEOS_ID = "9" * 32
VIDEO_ID = "8" * 32
COLLECTION_ID = "5" * 32
PERSON_ID = "7" * 32
BARE_PERSON_ID = "6" * 32


def item(iid: str, itype: str, name: str, **extra) -> dict:
    row = {
        "Id": iid,
        "Name": name,
        "Type": itype,
        "ServerId": SERVER_ID,
        "ImageTags": {"Primary": "tag1"},
        "UserData": {"PlaybackPositionTicks": 0, "PlayCount": 0, "Played": False},
        "RunTimeTicks": 5_400_000_0000,
        "ProviderIds": {},
    }
    row.update(extra)
    return row


# A biography long enough for the person page's sheet to page, in the closed alphabet.
BIOGRAPHY = "\n\n".join([" ".join(["s1a2b3c4d s5e6f7081 s9a0b1c2d"] * 40)] * 4)

# The movie's cast, and the person items behind it: one with every profile field, one with none.
# A server sends a birthday as its own midnight in UTC; this one is a server eight hours east.
CAST = [
    {"Id": PERSON_ID, "Name": "sperson01", "Role": "srole0001", "Type": "Actor",
     "PrimaryImageTag": "tag1"},
    {"Id": BARE_PERSON_ID, "Name": "sperson02", "Role": "srole0002", "Type": "Actor"},
]
PEOPLE = {
    PERSON_ID: item(PERSON_ID, "Person", "sperson01", Overview=BIOGRAPHY,
                    PremiereDate="1956-03-04T16:00:00.0000000Z",
                    EndDate="2017-06-01T16:00:00.0000000Z",
                    ProductionLocations=["splace001"]),
    BARE_PERSON_ID: item(BARE_PERSON_ID, "Person", "sperson02"),
}

CATALOG = [
    item(LIBRARY_ID, "CollectionFolder", "s11111111", CollectionType="movies"),
    item(MOVIE_ID, "Movie", "s3fa90c12", ProductionYear=2011, PremiereDate="2011-03-14", People=CAST),
    item(SHOW_ID, "Series", "s8bb12c00", ChildCount=1),
    item(VIDEO_ID, "Video", "s5d0e7a21"),
]

# The libraries /UserViews lists, and what each holds. A "Mixed Movies and Shows" library is a
# CollectionFolder with NO CollectionType (issue #35); a Home Videos one holds Video items (#38).
VIEWS = [
    CATALOG[0],
    item(MIXED_ID, "CollectionFolder", "s22222222"),
    item(HOME_VIDEOS_ID, "CollectionFolder", "s33333333", CollectionType="homevideos"),
]
CONTENTS = {
    LIBRARY_ID: [CATALOG[1]],
    MIXED_ID: [CATALOG[1], CATALOG[2], CATALOG[3]],
    HOME_VIDEOS_ID: [CATALOG[3]],
    COLLECTION_ID: [CATALOG[1], CATALOG[2]],
}
COLLECTIONS = [item(COLLECTION_ID, "BoxSet", "s44444444")]


# The user's configuration: GET /Users/Me serves it and POST /Users/Configuration replaces it
# whole, as the real server does (Settings > Audio & subtitle languages, jf/preferences.rs).
CONFIG = {
    "AudioLanguagePreference": "eng",
    "PlayDefaultAudioTrack": True,
    "SubtitleLanguagePreference": "",
    "SubtitleMode": "Default",
    "OrderedViews": [],
    "HidePlayedInLatest": True,
    "EnableNextEpisodeAutoPlay": True,
}

CULTURES = [
    {"Name": "English", "DisplayName": "English", "TwoLetterISOLanguageName": "en",
     "ThreeLetterISOLanguageName": "eng", "ThreeLetterISOLanguageNames": ["eng"]},
    {"Name": "French", "DisplayName": "French", "TwoLetterISOLanguageName": "fr",
     "ThreeLetterISOLanguageName": "fre", "ThreeLetterISOLanguageNames": ["fre", "fra"]},
    {"Name": "German", "DisplayName": "German", "TwoLetterISOLanguageName": "de",
     "ThreeLetterISOLanguageName": "ger", "ThreeLetterISOLanguageNames": ["ger", "deu"]},
    {"Name": "Japanese", "DisplayName": "Japanese", "TwoLetterISOLanguageName": "ja",
     "ThreeLetterISOLanguageName": "jpn", "ThreeLetterISOLanguageNames": ["jpn"]},
]


def json_bytes(obj) -> bytes:
    return json.dumps(obj).encode()


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        print(f"mock_jf: {fmt % args}", flush=True)

    def _send(self, status: int, body: bytes, ctype="application/json"):
        self.send_response(status)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        path = urlparse(self.path).path.rstrip("/") or "/"
        if path == "/System/Info/Public":
            return self._send(200, json_bytes({
                "Id": SERVER_ID, "ServerName": "s00000001", "Version": "10.11.0",
                "ProductName": "Jellyfin Server", "StartupWizardCompleted": True,
            }))
        if path == "/Users/Me":
            return self._send(200, json_bytes({
                "Id": USER_ID, "Name": "suser0001", "ServerId": SERVER_ID,
                "Configuration": CONFIG,
            }))
        if path == "/Localization/Cultures":
            return self._send(200, json_bytes(CULTURES))
        if path == "/UserViews":
            return self._send(200, json_bytes({"Items": VIEWS, "TotalRecordCount": len(VIEWS)}))
        if path == "/Items":
            q = parse_qs(urlparse(self.path).query)
            rows = CONTENTS.get(q.get("ParentId", [LIBRARY_ID])[0], [])
            types = q.get("IncludeItemTypes", [""])[0]
            if types:
                rows = [r for r in rows if r["Type"] in types.split(",")]
            return self._send(200, json_bytes({"Items": rows, "TotalRecordCount": len(rows)}))
        if path.startswith("/Items/") and path.endswith("/SpecialFeatures"):
            return self._send(200, json_bytes([]))
        if path == "/Items/Latest":
            return self._send(200, json_bytes([CATALOG[1]]))
        if path == "/Items/Filters2":
            return self._send(200, json_bytes({"Genres": []}))
        if path.startswith("/Items/") and path.endswith("/Collections"):
            iid = path.split("/")[2]
            rows = [c for c in COLLECTIONS if any(m["Id"] == iid for m in CONTENTS[c["Id"]])]
            return self._send(200, json_bytes({"Items": rows, "TotalRecordCount": len(rows)}))
        if path.startswith("/Items/") and "/Images/" not in path:
            iid = path.split("/")[2]
            found = PEOPLE.get(iid) or next((x for x in CATALOG + COLLECTIONS if x["Id"] == iid), CATALOG[1])
            return self._send(200, json_bytes(found))
        if path in ("/UserItems/Resume", "/Shows/NextUp"):
            return self._send(200, json_bytes({"Items": [CATALOG[1]], "TotalRecordCount": 1}))
        if path == "/QuickConnect/Enabled":
            return self._send(200, b"true")
        if path == "/QuickConnect/Connect":
            return self._send(200, json_bytes({"Authenticated": False}))
        if path.startswith("/Videos/") and "/stream" in path:
            self._send(200, b"\x00" * 16, "application/octet-stream")
            return
        self._send(404, b"{}")

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0") or 0)
        body = self.rfile.read(length) if length else b""
        path = urlparse(self.path).path.rstrip("/") or "/"
        if path == "/Users/Configuration":
            CONFIG.clear()
            CONFIG.update(json.loads(body or b"{}"))
            return self._send(204, b"")
        if path == "/Users/AuthenticateByName":
            return self._send(200, json_bytes({
                "AccessToken": TOKEN,
                "User": {"Id": USER_ID, "Name": "suser0001"},
                "SessionInfo": {"Id": "sess1"},
            }))
        if path == "/QuickConnect/Initiate":
            return self._send(200, json_bytes({"Secret": "sec", "Code": "123456"}))
        if path.endswith("/PlaybackInfo"):
            return self._send(200, json_bytes({
                "MediaSources": [{
                    "Id": MOVIE_ID,
                    "SupportsDirectPlay": True,
                    "SupportsDirectStream": True,
                    "SupportsTranscoding": True,
                    "Path": "file.mkv",
                    "Container": "mkv",
                    "MediaStreams": [],
                }],
                "PlaySessionId": "play1",
            }))
        if path.startswith("/Sessions/Playing"):
            return self._send(204, b"")
        self._send(404, b"{}")

    def do_DELETE(self):
        self._send(204, b"")


# ---------------------------------------------------------------- the seeded library ----
# `--seed` serves this instead of the fixed answers above, which stay for their own users.
# A request it cannot answer is a 404 recorded in `server.unknown`, never a made-up answer.

# An item's GUID begins with 13 hex digits of the integer key the client derives from it
# (rust-modules/src/jf/ids.rs), so the focus flows' 1001 (first movie) and 2001 (first show) hold.
SEEDED_LIBRARIES = ((1, "movies"), (2, "tvshows"), (3, None), (4, "homevideos"))
SEEDED_EPOCH = 1_690_000_000
TICKS_PER_SECOND = 10_000_000


def iso(seconds: int) -> str:
    return time.strftime("%Y-%m-%dT%H:%M:%S.0000000Z", time.gmtime(seconds))


def png(width: int, height: int, rgb: bytes) -> bytes:
    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    rows = (b"\x00" + rgb * width) * height
    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def page(rows: list, q: dict) -> dict:
    start = int(q.get("startindex", 0))
    end = start + int(q["limit"]) if "limit" in q else None
    return {"Items": rows[start:end], "TotalRecordCount": len(rows), "StartIndex": start}


class SeededLibrary:
    def __init__(self, seed: int):
        self.seed = seed
        self.rng = random.Random(seed)
        self.items: dict[str, dict] = {}  # every item by GUID; "_" keys never go on the wire
        self.clock = SEEDED_EPOCH + 20_000_000  # advances per write, so answers never read the time
        self.views = [self._add(key, "CollectionFolder", None, CollectionType=kind)
                      for key, kind in SEEDED_LIBRARIES]
        movies, shows, mixed, videos = self.views
        self.genres = [self._add(200 + n, "Genre", None) for n in range(1, 9)]
        self.tags = [self._name() for _ in range(4)]
        self.people = [self._add(100 + n, "Person", None, Overview=self._words(60),
                                 PremiereDate=iso(n * 10_000_000),
                                 ProductionLocations=[self._name()]) for n in range(1, 21)]
        films = [self._movie(1000 + n, movies) for n in range(1, 131)]
        for n in range(1, 25):
            self._show(2000 + n, shows, seasons=2, episodes=6)
        for n in range(1, 7):
            self._movie(4000 + n, mixed)
        self._show(2025, mixed, seasons=1, episodes=3)
        for n in range(1, 9):
            self._video(3000 + n, videos)
        for n in range(1, 4):
            members = films[n * 7:n * 7 + 5]
            self._add(5000 + n, "BoxSet", None, ChildCount=len(members),
                      _members=[m["Id"] for m in members])
        self._seed_watch_state()

    # --- generation --------------------------------------------------------------------------

    def _name(self) -> str:
        return "s%08x" % self.rng.getrandbits(32)

    def _words(self, n: int) -> str:
        return " ".join(self._name() for _ in range(n))

    def _add(self, key: int, kind: str, parent: dict | None, **extra) -> dict:
        tail = hashlib.sha256(f"{self.seed}:{key}".encode()).hexdigest()
        iid = format(key, "013x") + tail[:19]
        name = self._name()
        row = {"Id": iid, "Name": name, "SortName": name, "Type": kind, "ServerId": SERVER_ID,
               "DateCreated": iso(SEEDED_EPOCH + key * 60), "ImageTags": {"Primary": tail[20:28]},
               "UserData": {"PlaybackPositionTicks": 0, "PlayCount": 0, "Played": False,
                            "IsFavorite": False},
               "_key": key}
        if parent:
            row["ParentId"] = parent["Id"]
        row.update(extra)
        self.items[iid] = row
        return row

    def _credit(self, person: dict, kind: str) -> dict:
        role = {"Role": self._name()} if kind == "Actor" else {}
        return {"Name": person["Name"], "Id": person["Id"], "Type": kind,
                "PrimaryImageTag": person["ImageTags"]["Primary"], **role}

    def _cast(self, actors: int) -> list:
        chosen = self.rng.sample(self.people, actors + 2)
        kinds = ["Actor"] * actors + ["Director", "Writer"]
        return [self._credit(p, k) for p, k in zip(chosen, kinds)]

    def _describe(self, row: dict) -> None:
        year = 1990 + self.rng.randrange(35)
        row.update(ProductionYear=year, PremiereDate=f"{year}-03-14T00:00:00.0000000Z",
                   Overview=self._words(24), BackdropImageTags=[row["ImageTags"]["Primary"]],
                   CommunityRating=6.0 + self.rng.randrange(40) / 10, CriticRating=60 + self.rng.randrange(40))

    def _playable(self, row: dict, minutes: int) -> None:
        ticks = minutes * 60 * TICKS_PER_SECOND
        streams = [{"Type": "Video", "Index": 0, "Codec": "h264", "Width": 1920, "Height": 1080,
                    "IsDefault": True},
                   {"Type": "Audio", "Index": 1, "Codec": "ac3", "Language": "eng", "Channels": 6,
                    "IsDefault": True, "DisplayTitle": "English (AC3 5.1)"}]
        row.update(RunTimeTicks=ticks, MediaSources=[{
            "Id": row["Id"], "Name": row["Name"], "Protocol": "File", "Path": f"{row['Name']}.mkv",
            "Container": "mkv", "Size": 1_000_000_000, "Bitrate": 8_000_000, "RunTimeTicks": ticks,
            "SupportsDirectPlay": True, "SupportsDirectStream": True, "SupportsTranscoding": True,
            "DefaultAudioStreamIndex": 1, "MediaStreams": streams}])

    def _movie(self, key: int, library: dict) -> dict:
        row = self._add(key, "Movie", library)
        self._describe(row)
        minutes = 80 + self.rng.randrange(80)
        self._playable(row, minutes)
        step = minutes * 10 * TICKS_PER_SECOND
        row.update(OfficialRating="PG-13", Taglines=[self._words(4)], Studios=[{"Name": self._name()}],
                   Genres=[g["Name"] for g in self.rng.sample(self.genres, 2)],
                   Tags=[self.rng.choice(self.tags)], People=self._cast(5),
                   Chapters=[{"StartPositionTicks": i * step, "Name": self._name()} for i in range(6)])
        return row

    def _video(self, key: int, library: dict) -> None:
        row = self._add(key, "Video", library)
        row.update(Overview=self._words(12), ProductionYear=2020)
        self._playable(row, 3 + self.rng.randrange(20))

    def _show(self, key: int, library: dict, seasons: int, episodes: int) -> None:
        show = self._add(key, "Series", library)
        self._describe(show)
        show.update(OfficialRating="TV-14", Studios=[{"Name": self._name()}], Status="Continuing",
                    Genres=[g["Name"] for g in self.rng.sample(self.genres, 2)],
                    Tags=[self.rng.choice(self.tags)], People=self._cast(6),
                    ChildCount=seasons, RecursiveItemCount=seasons * episodes)
        inherited = {"SeriesId": show["Id"], "SeriesName": show["Name"],
                     "SeriesPrimaryImageTag": show["ImageTags"]["Primary"],
                     "ParentBackdropItemId": show["Id"], "ParentBackdropImageTags": show["BackdropImageTags"]}
        for s in range(1, seasons + 1):
            season = self._add(key * 10 + s, "Season", show, IndexNumber=s, ChildCount=episodes,
                               RecursiveItemCount=episodes, **inherited)
            for e in range(1, episodes + 1):
                row = self._add(season["_key"] * 10 + e, "Episode", season, IndexNumber=e,
                                ParentIndexNumber=s, SeasonId=season["Id"], SeasonName=season["Name"],
                                Overview=self._words(20), People=self._cast(3),
                                PremiereDate=f"{show['ProductionYear']}-{s:02d}-{e:02d}T00:00:00.0000000Z",
                                ProductionYear=show["ProductionYear"], **inherited)
                self._playable(row, 40 + self.rng.randrange(20))

    def _seed_watch_state(self) -> None:
        playable = sorted((r for r in self.items.values() if "MediaSources" in r), key=lambda r: r["_key"])
        for i, row in enumerate(playable):
            data = row["UserData"]
            if i % 3 == 0:
                data.update(Played=True, PlayCount=1, LastPlayedDate=iso(SEEDED_EPOCH + 10_000_000 + i))
            elif i % 6 == 1:
                data.update(PlaybackPositionTicks=row["RunTimeTicks"] // 3,
                            LastPlayedDate=iso(SEEDED_EPOCH + 10_100_000 + i))
        for key in (1002, 1012, 2002, 200111, 101):
            next(r for r in self.items.values() if r["_key"] == key)["UserData"]["IsFavorite"] = True

    # --- reading -----------------------------------------------------------------------------

    def of(self, *kinds: str) -> list:
        return sorted((r for r in self.items.values() if r["Type"] in kinds), key=lambda r: r["_key"])

    def within(self, row: dict, ancestor: str) -> bool:
        while row := self.items.get(row.get("ParentId", "")):
            if row["Id"] == ancestor:
                return True
        return False

    def leaves(self, folder: dict) -> list:
        return [r for r in self.of("Episode") if self.within(r, folder["Id"])]

    def user_data(self, row: dict) -> dict:
        if row["Type"] not in ("Series", "Season"):
            return dict(row["UserData"])
        unplayed = sum(not e["UserData"]["Played"] for e in self.leaves(row))
        return {**row["UserData"], "UnplayedItemCount": unplayed, "Played": unplayed == 0}

    def dto(self, row: dict, fields: str | None = None) -> dict:
        """The wire item. A list (`fields` given) carries the heavy members only when asked."""
        out = {k: v for k, v in row.items() if not k.startswith("_")}
        out["UserData"] = self.user_data(row)
        if fields is not None:
            asked = fields.split(",")
            for heavy in ("People", "MediaSources", "Chapters"):
                if heavy not in asked:
                    out.pop(heavy, None)
        return out

    def listing(self, rows: list, q: dict) -> dict:
        out = page(rows, q)
        out["Items"] = [self.dto(r, q.get("fields", "")) for r in out["Items"]]
        return out

    def items_query(self, q: dict) -> list:
        parent = self.items.get(q.get("parentid", ""))
        types = [t for t in q.get("includeitemtypes", "").split(",") if t]
        if "ids" in q:
            rows = [self.items[i] for i in q["ids"].split(",") if i in self.items]
        elif parent and parent["Type"] == "BoxSet":
            rows = [self.items[i] for i in parent["_members"]]
        else:
            rows = self.of(*(types or ("Movie", "Series", "Season", "Episode", "Video", "BoxSet")))
            if "parentid" in q:
                recursive = q.get("recursive") == "true"
                rows = [r for r in rows if (self.within(r, q["parentid"]) if recursive
                                            else r.get("ParentId") == q["parentid"])]
        if types:
            rows = [r for r in rows if r["Type"] in types]
        if "personids" in q:
            rows = [r for r in rows if any(p["Id"] == q["personids"] for p in r.get("People", []))]
        # The values of one parameter are alternatives; each parameter narrows the others.
        if "genreids" in q:
            names = {self.items[i]["Name"] for i in q["genreids"].split(",") if i in self.items}
            rows = [r for r in rows if names & set(r.get("Genres", []))]
        for param, field in (("genres", "Genres"), ("tags", "Tags")):
            if param in q:
                rows = [r for r in rows if set(q[param].split("|")) & set(r.get(field, []))]
        if "namestartswith" in q:
            rows = [r for r in rows if r["SortName"].lower().startswith(q["namestartswith"].lower())]
        if "namelessthan" in q:
            rows = [r for r in rows if r["SortName"].lower() < q["namelessthan"].lower()]
        if q.keys() & {"anyprovideridequals", "hasimdbid", "hastmdbid", "hastvdbid"}:
            raise ValueError("provider ids")  # no seeded item has one
        if "searchterm" in q:
            term = q["searchterm"].lower()
            rows = [r for r in rows if term in r["Name"].lower()]
        if q.get("filters") == "IsUnplayed":
            rows = [r for r in rows if not self.user_data(r)["Played"]]
        elif q.get("filters") == "IsFavorite":
            rows = [r for r in rows if r["UserData"]["IsFavorite"]]
        elif "filters" in q:
            raise ValueError("filters")
        if "sortby" in q:
            rows = self.sort(rows, q["sortby"].split(","), q.get("sortorder") == "Descending")
        return rows

    def sort(self, rows: list, fields: list, descending: bool) -> list:
        if fields[0] == "Random":
            return sorted(rows, key=lambda r: hashlib.sha256(r["Id"].encode()).digest())
        values = {
            "SortName": lambda r: r["SortName"], "DateCreated": lambda r: r["DateCreated"],
            "PremiereDate": lambda r: r.get("PremiereDate", ""),
            "ProductionYear": lambda r: r.get("ProductionYear", 0),
            "CommunityRating": lambda r: r.get("CommunityRating", 0),
            "CriticRating": lambda r: r.get("CriticRating", 0),
            "DatePlayed": lambda r: r["UserData"].get("LastPlayedDate", ""),
            "PlayCount": lambda r: r["UserData"]["PlayCount"],
            "Runtime": lambda r: r.get("RunTimeTicks", 0),
            "SeriesSortName": lambda r: r.get("SeriesName", ""),
            "ParentIndexNumber": lambda r: r.get("ParentIndexNumber", 0),
            "IndexNumber": lambda r: r.get("IndexNumber", 0),
        }
        if not set(fields) <= values.keys():
            raise ValueError("sortby")
        return sorted(rows, key=lambda r: [values[f](r) for f in fields], reverse=descending)

    def resume(self, q: dict) -> list:
        rows = [r for r in self.of("Movie", "Episode", "Video")
                if r["UserData"]["PlaybackPositionTicks"] > 0
                and ("parentid" not in q or self.within(r, q["parentid"]))]
        return self.sort(rows, ["DatePlayed"], True)

    def next_up(self, q: dict) -> list:
        found = []
        for show in self.of("Series"):
            if q.get("seriesid", show["Id"]) != show["Id"]:
                continue
            if "parentid" in q and not self.within(show, q["parentid"]):
                continue
            episodes = self.leaves(show)
            seen = [i for i, e in enumerate(episodes) if e["UserData"]["Played"]]
            if not seen and "seriesid" not in q:
                continue
            after = episodes[seen[-1] + 1 if seen else 0:]
            if not after:
                continue
            if q.get("enableresumable") == "false" and after[0]["UserData"]["PlaybackPositionTicks"]:
                continue
            last = max((e["UserData"].get("LastPlayedDate", "") for e in episodes), default="")
            found.append((last, after[0]))
        return [row for _, row in sorted(found, key=lambda pair: pair[0], reverse=True)]

    def get(self, path: str, q: dict):
        """A JSON-able answer, or None for a request this library does not know."""
        parts = path.strip("/").split("/")
        fields = q.get("fields", "")
        if path == "/UserViews":
            return self.listing(self.views, {})
        if path == "/Items":
            return self.listing(self.items_query(q), q)
        if path == "/Items/Latest":
            # Newest first; the client groups a show library by series.
            rows = [r for r in self.of("Movie", "Series", "Video") if self.within(r, q.get("parentid", ""))]
            if CONFIG.get("HidePlayedInLatest"):
                rows = [r for r in rows if not self.user_data(r)["Played"]]
            return [self.dto(r, fields) for r in rows[::-1][:int(q.get("limit", 20))]]
        if path in ("/Items/Filters", "/Items/Filters2"):
            rows = self.items_query({**q, "recursive": "true"})
            genres = [g for g in self.genres if any(g["Name"] in r.get("Genres", []) for r in rows)]
            tags = sorted({t for r in rows for t in r.get("Tags", [])})
            if path.endswith("2"):
                return {"Genres": [{"Name": g["Name"], "Id": g["Id"]} for g in genres], "Tags": []}
            return {"Genres": [g["Name"] for g in genres], "Tags": tags}
        if path == "/UserItems/Resume":
            return self.listing(self.resume(q), q)
        if path == "/Shows/NextUp":
            return self.listing(self.next_up(q), q)
        if path == "/Persons":
            term = q.get("searchterm", "").lower()
            favourite = q.get("isfavorite") == "true"
            return self.listing([p for p in self.people if term in p["Name"].lower()
                                 and (p["UserData"]["IsFavorite"] or not favourite)], q)
        # No channels and no extra subtitle fonts: what a server without them answers.
        if path in ("/LiveTv/Channels", "/LiveTv/Programs"):
            return {"Items": [], "TotalRecordCount": 0}
        if path == "/FallbackFont/Fonts":
            return []
        if path == "/Users/Public":
            return [{"Id": USER_ID, "Name": "suser0001", "ServerId": SERVER_ID, "HasPassword": True}]
        if len(parts) == 2 and parts[0] == "Items" and parts[1] in self.items:
            return self.dto(self.items[parts[1]])
        if len(parts) == 2 and parts[0] == "MediaSegments" and parts[1] in self.items:
            return self.segments(self.items[parts[1]])
        row = self.items.get(parts[1]) if len(parts) > 2 else None
        if row is None:
            return None
        if parts[0] == "Items" and len(parts) == 3:
            if parts[2] in ("SpecialFeatures", "LocalTrailers"):
                return []
            if parts[2] == "Intros":
                return {"Items": [], "TotalRecordCount": 0}
            if parts[2] == "Collections":
                return self.listing([b for b in self.of("BoxSet") if row["Id"] in b["_members"]], q)
            if parts[2] == "Similar":
                shared = set(row.get("Genres", []))
                return self.listing([r for r in self.of(row["Type"])
                                     if r["Id"] != row["Id"] and shared & set(r.get("Genres", []))], q)
        if parts[0] == "Items" and len(parts) == 5 and parts[2:4] == ["RemoteSearch", "Subtitles"]:
            return []
        if parts[0] == "Shows" and len(parts) == 3 and parts[2] == "Seasons":
            return self.listing([r for r in self.of("Season") if r["SeriesId"] == row["Id"]], q)
        if parts[0] == "Shows" and len(parts) == 3 and parts[2] == "Episodes":
            rows = [r for r in self.leaves(row) if q.get("seasonid", r["SeasonId"]) == r["SeasonId"]]
            if "adjacentto" in q:
                at = [r["Id"] for r in rows].index(q["adjacentto"])
                rows = rows[max(at - 1, 0):at + 2]
            if "sortby" in q:
                rows = self.sort(rows, q["sortby"].split(","), q.get("sortorder") == "Descending")
            return self.listing(rows, q)
        return None

    def segments(self, row: dict) -> dict:
        ticks = row.get("RunTimeTicks", 0)
        spans = []
        if row["Type"] == "Episode":
            spans.append(("Intro", 30 * TICKS_PER_SECOND, 90 * TICKS_PER_SECOND))
        if row["Type"] in ("Movie", "Episode"):
            spans.append(("Outro", ticks - 60 * TICKS_PER_SECOND, ticks))
        return {"Items": [{"ItemId": row["Id"], "Type": k, "StartTicks": a, "EndTicks": b}
                          for k, a, b in spans], "TotalRecordCount": len(spans)}

    def image(self, row: dict, kind: str, q: dict) -> bytes | None:
        if kind not in ("Primary", "Backdrop", "Thumb"):
            return None
        wide = kind != "Primary" or row["Type"] in ("Episode", "Video")
        aw, ah = (16, 9) if wide else (2, 3)
        unit = min(min(int(q.get("maxwidth", 400)), 1920) // aw, min(int(q.get("maxheight", 600)), 1080) // ah)
        rgb = hashlib.sha256(f"{row['Id']}:{kind}".encode()).digest()[:3]
        return png(max(unit, 1) * aw, max(unit, 1) * ah, rgb)

    # --- writing -----------------------------------------------------------------------------

    def now(self) -> str:
        self.clock += 1
        return iso(self.clock)

    def mark(self, row: dict, member: str, on: bool) -> dict:
        if member == "UserFavoriteItems":
            row["UserData"]["IsFavorite"] = on
        else:
            for target in [row, *(self.leaves(row) if row["Type"] in ("Series", "Season") else [])]:
                target["UserData"].update(Played=on, PlayCount=int(on), PlaybackPositionTicks=0)
                if on:
                    target["UserData"]["LastPlayedDate"] = self.now()
                else:
                    target["UserData"].pop("LastPlayedDate", None)
        return self.user_data(row)

    def report(self, path: str, body: dict) -> None:
        if not isinstance(body, dict) or body.get("ItemId") not in self.items:
            raise ValueError("ItemId")
        row = self.items[body["ItemId"]]
        if path == "/Sessions/Playing" or body.get("Failed"):
            return
        position = body.get("PositionTicks", 0)
        runtime = row.get("RunTimeTicks", 0)
        if path.endswith("/Stopped") and position >= runtime * 9 // 10:
            self.mark(row, "UserPlayedItems", True)
        else:
            if position < runtime // 20:  # the server's default minimum for a resume point
                position = 0
            row["UserData"].update(PlaybackPositionTicks=position, LastPlayedDate=self.now())


class SeededHandler(Handler):
    """`Handler`'s server-level answers, with every catalog request answered from the library."""

    FIXED_GET = ("/System/Info/Public", "/Users/Me", "/Localization/Cultures",
                 "/QuickConnect/Enabled", "/QuickConnect/Connect")
    FIXED_POST = ("/Users/Configuration", "/Users/AuthenticateByName", "/QuickConnect/Initiate")

    def _request(self):
        url = urlparse(self.path)
        return url.path.rstrip("/") or "/", {k.lower(): v[0] for k, v in parse_qs(url.query).items()}

    def _json(self, answer):
        self._send(200, json_bytes(answer))

    def _unknown(self):
        entry = f"{self.command} {self.path}"
        self.server.unknown.append(entry)
        print(f"mock_jf: UNKNOWN {entry}", flush=True)
        self._send(404, b"{}")

    def do_GET(self):
        path, q = self._request()
        if path in self.FIXED_GET:
            return super().do_GET()
        library = self.server.library
        parts = path.strip("/").split("/")
        row = library.items.get(parts[1]) if len(parts) > 1 else None
        if row and len(parts) == 4 and parts[0] == "Items" and parts[2] == "Images":
            try:
                picture = library.image(row, parts[3], q)
            except ValueError:
                return self._unknown()
            # An item without that artwork is a real 404, not a gap in the mock.
            return self._send(200, picture, "image/png") if picture else self._send(404, b"{}")
        if row and len(parts) == 3 and parts[0] == "Videos" and parts[2].startswith("stream."):
            return super().do_GET()
        # A parameter value it cannot answer is as unknown as a path.
        try:
            if path == "/Playback/BitrateTest":
                return self._send(200, bytes(min(int(q.get("size", 0)), 10_000_000)), "application/octet-stream")
            with self.server.lock:
                answer = library.get(path, q)
        except ValueError:
            return self._unknown()
        return self._unknown() if answer is None else self._json(answer)

    def do_POST(self):
        path, _ = self._request()
        if path in self.FIXED_POST:
            return super().do_POST()
        length = int(self.headers.get("Content-Length", "0") or 0)
        try:
            body = json.loads(self.rfile.read(length) or b"{}") if length else {}
        except ValueError:
            return self._unknown()
        library = self.server.library
        parts = path.strip("/").split("/")
        row = library.items.get(parts[1]) if len(parts) > 1 else None
        if path == "/Users/AuthenticateWithQuickConnect":
            return self._json({"AccessToken": TOKEN, "ServerId": SERVER_ID,
                               "User": {"Id": USER_ID, "Name": "suser0001"}})
        if path in ("/Sessions/Logout", "/LiveStreams/Close"):
            return self._send(204, b"")
        if path in ("/Sessions/Playing", "/Sessions/Playing/Progress", "/Sessions/Playing/Stopped"):
            try:
                with self.server.lock:
                    library.report(path, body)
            except ValueError:
                return self._unknown()
            return self._send(204, b"")
        if row and len(parts) == 3 and parts[0] == "Items" and parts[2] == "PlaybackInfo":
            return self._json({"MediaSources": row.get("MediaSources", []), "PlaySessionId": "play1"})
        return self._mark(True)

    def do_DELETE(self):
        if self._request()[0] == "/Videos/ActiveEncodings":
            return self._send(204, b"")
        return self._mark(False)

    def _mark(self, on: bool):
        parts = self._request()[0].strip("/").split("/")
        row = self.server.library.items.get(parts[-1])
        if not row or len(parts) != 2 or parts[0] not in ("UserPlayedItems", "UserFavoriteItems"):
            return self._unknown()
        with self.server.lock:
            answer = self.server.library.mark(row, parts[0], on)
        return self._json(answer)


def make_server(host: str, port: int, seed: int | None = None) -> ThreadingHTTPServer:
    if seed is None:
        return ThreadingHTTPServer((host, port), Handler)
    httpd = ThreadingHTTPServer((host, port), SeededHandler)
    httpd.library, httpd.lock, httpd.unknown = SeededLibrary(seed), threading.Lock(), []
    return httpd


def serve(host: str, port: int, seed: int | None = None):
    httpd = make_server(host, port, seed)
    print(f"mock_jf: serving on http://{host}:{httpd.server_address[1]}", flush=True)
    httpd.serve_forever()


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--host", default="127.0.0.1")
    p.add_argument("--port", type=int, default=8096)
    p.add_argument("--seed", type=int)
    args = p.parse_args()
    serve(args.host, args.port, args.seed)


if __name__ == "__main__":
    main()
