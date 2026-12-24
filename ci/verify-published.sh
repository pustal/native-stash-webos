#!/usr/bin/env bash
# verify-published.sh — check what the PUBLIC can actually download, after a release exists.
#
#   ci/verify-published.sh vX.Y.Z
#
# Everything that can be asserted BEFORE publishing lives in ci/check-package.py, which CI runs on
# every build. This script exists for the half that cannot: it needs a published release to look
# at. It downloads the real assets and re-derives every claim from them — the hash in four places,
# whether `shasum -c` works where a user stands, who uploaded the files, and whether any payload
# file carries a build machine's directory layout.
#
# It is a CI job, not a checklist item, for the reason the whole exercise exists: v0.2.1 was
# published by hand, which skipped every gate, and a checklist would have been skipped with them.
#
# `io.github.pustal.nativestash` is written out three times below and every one is deliberate, not a leftover
# the FLAVOR work missed: a release is always the STABLE flavour, never `io.github.pustal.nativestash.debug`
# (docs/two-installs.md). The trailing `/` in the `applications/io.github.pustal.nativestash/` payload path is
# load-bearing for the flip side of the same fact — the stable id is a PREFIX of the debug id, so an
# unanchored match would also walk a debug install's directory if one ever landed in an archive.
set -uo pipefail
cd "$(git rev-parse --show-toplevel)" || exit 2

PASS=0; FAIL=0; NOTE=0
ok()   { printf '  \033[32mok\033[0m    %s\n' "$1"; PASS=$((PASS+1)); }
bad()  { printf '  \033[31mFAIL\033[0m  %s\n' "$1"; FAIL=$((FAIL+1)); }
note() { printf '  \033[33mnote\033[0m  %s\n' "$1"; NOTE=$((NOTE+1)); }
head_() { printf '\n\033[1m== %s ==\033[0m\n' "$1"; }

# A build-machine path in a shipped file: `ci/hostpath.py`, the same rule (and the same tests,
# `ci/test_hostpath.py`) that check-package.py applies before publishing and gen-release-audit.py
# records in the audit. This used to be a third copy here, written in grep, and it had drifted.
scan_paths() { # $1 = file
  local hits
  hits=$(python3 ci/hostpath.py "$1") && return 0
  printf '%s\n' "$hits" | sed 's/^/          /'
  return 1
}

# ---------------------------------------------------------------- published mode
TAG="${1:?usage: ci/verify-published.sh vX.Y.Z}"
if true; then
  VER="${TAG#v}"
  WORK=$(mktemp -d); trap 'rm -rf "$WORK"' EXIT
  head_ "what the public downloads — $TAG"

  gh release download "$TAG" -D "$WORK" --clobber >/dev/null 2>&1 \
    || { bad "release $TAG has downloadable assets"; exit 1; }
  IPK="$WORK/io.github.pustal.nativestash_${VER}_arm.ipk"
  [ -f "$IPK" ] && ok "the .ipk is published" || { bad "no .ipk asset named for $VER"; exit 1; }

  SHA=$(shasum -a 256 "$IPK" | cut -d' ' -f1)

  # The checksum file has to verify where a USER stands — beside the .ipk, not in pkg/.
  ( cd "$WORK" && shasum -a 256 -c ipk.sha256 >/dev/null 2>&1 ) \
    && ok "shasum -c works where the two assets land side by side" \
    || bad "ipk.sha256 does not verify beside the .ipk (a pkg/ prefix in it breaks this for everyone)"

  # Four copies of the hash must agree: the artifact, the checksum file, the manifest, the note.
  grep -q "$SHA" "$WORK/ipk.sha256" 2>/dev/null && ok "checksum file matches the artifact" || bad "checksum file disagrees with the artifact"
  python3 - "$WORK/io.github.pustal.nativestash.manifest.json" "$SHA" "$IPK" <<'PY' && ok "manifest hash and size match the artifact" || bad "manifest disagrees with the artifact"
import json, sys, os
m = json.load(open(sys.argv[1]))
sys.exit(0 if m["ipkHash"]["sha256"] == sys.argv[2] and m["ipkSize"] == os.path.getsize(sys.argv[3]) else 1)
PY
  gh release view "$TAG" --json body --jq .body 2>/dev/null | grep -q "$SHA" \
    && ok "the release note quotes this hash" || bad "the note's hash is not the published artifact's"

  # Who built it. A person's name here means the gates did not run.
  UP=$(gh api "repos/pustal/native-stash-webos/releases/tags/$TAG" --jq '[.assets[].uploader.login] | unique | join(",")' 2>/dev/null)
  [ "$UP" = "github-actions[bot]" ] && ok "assets uploaded by CI" \
    || bad "assets uploaded by '$UP' — hand-published, so the build/verify gates were skipped"

  # Every payload file, not just the binary. check-elf.sh only ever looked at pkg/nativestash, which
  # is how the maintainer's working directory shipped inside three FFmpeg libraries.
  ( cd "$WORK" && python3 -c "
d=open('$(basename "$IPK")','rb').read(); i=d.find(b'data.tar.gz')
open('data.tar.gz','wb').write(d[i+60:i+60+int(d[i+48:i+58])])" && tar xzf data.tar.gz ) >/dev/null 2>&1
  DIRTY=0
  for f in "$WORK"/usr/palm/applications/io.github.pustal.nativestash/*; do
    [ -f "$f" ] || continue
    scan_paths "$f" || { bad "$(basename "$f") carries a build-machine path"; DIRTY=1; }
  done
  [ "$DIRTY" = 0 ] && ok "no payload file carries a build-machine path"

  printf '\n%d passed, %d failed, %d to look at\n' "$PASS" "$FAIL" "$NOTE"
  [ "$FAIL" -eq 0 ] || exit 1
  exit 0
fi
