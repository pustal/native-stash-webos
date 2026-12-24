/* PlxNative — an unofficial native Plex client for LG webOS.
 * Copyright © 2026 Gleb Linnik. Licensed under GPL-3.0-or-later; see LICENSE at the repository
 * root, and THIRD-PARTY-NOTICES.md for the components this links or redistributes.
 * Not affiliated with, endorsed by, or sponsored by Plex GmbH or LG Electronics.
 *
 * nativestash — native webOS Plex client. BOOT SHIM only: the app core is Rust
 * nj_run() (rust-modules). This file stays C for the genuinely low-level
 * bootstrap that must run before any Rust executes — the async-signal-safe crash
 * tracer, the event-log handle, stderr capture, and process bring-up. Everything
 * else (SDL, the event loop, input, playback orchestration, draw) is Rust. */
#include "app.h"
#include "crashtrace.h"  /* the fatal-signal tracer — its own TU, so ci/crashtrace-test.c can fault it */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <signal.h>
#include <unistd.h>
#include <fcntl.h>
#include <sys/stat.h>   /* fchmod — the log sinks are created 0600, see open_log_0600 */
#include <dlfcn.h>
#include <pthread.h>
#include <stdbool.h>

FILE *elogf = NULL;   /* shared event/diagnostic log (extern in app.h); used by the
                       * crash handler here and by the starfish.c seam. Opened "w" each
                       * launch, so it is TRUNCATED on relaunch — do not rely on it to
                       * survive a crash+relaunch (that is what the crash log and `crash_fd` are for). */
/* The crash log has no `FILE *` any more, only a raw descriptor handed to `nj_crash_install`: its
 * ONLY writer is the signal handler, and stdio is not usable there. See `src/crashtrace.c`. */

extern int nj_run(const char *pms_host, int pms_port);  /* Rust app core (no creds — session or /tmp/nativestash-token) */
extern int nj_sentry_spool_external(const char *path); /* Sentry daemon's spool-only re-entry */
extern void nj_launch_params(const char *params);      /* webOS launch params (argv[1]) -> deep link */
extern void nj_crash_write_image_marker(int fd); /* identify this binary in the append-only log */
extern int nj_lifecycle(const char *payload);    /* SAM lifecycle message -> 2 on close */
extern int nj_webos_major(void);                 /* webOS major release from nyx, 0 if unknown */
extern int SDL_PushEvent(void *event);

/* `HContext` from the NDK's webos-helpers/libhelpers.h. */
typedef struct {
    bool (*callback)(void *sh, void *reply, void *ctx);
    void *userdata;
    void *unknown;
    int multiple;
    int pub;
    unsigned long ret_token;
} HContext;
static const char *(*h_message)(void *msg);

/* Backstop only: the normal exit is `nj_run` returning once SDL_QUIT has run the app's own
 * shutdown (it waits for the stop scrobble and the player's release, both bounded and both
 * longer than the 1 s LG's SDL allows). Hitting this means the quit path hung. */
#define CLOSE_BACKSTOP_SECS 5

static void *force_exit(void *arg) {
    (void)arg;
    sleep(CLOSE_BACKSTOP_SECS);
    _exit(0);
}

/* What LG's SDL does on `close`, except that the forced exit waits for the app's own quit path. */
static bool on_lifecycle(void *sh, void *msg, void *ctx) {
    (void)sh; (void)ctx;
    const char *payload = h_message(msg);
    if (payload && nj_lifecycle(payload) == 2) {
        union { unsigned type; char pad[64]; } quit = { .type = 0x100 };
        SDL_PushEvent(&quit);
        pthread_t t;
        if (pthread_create(&t, NULL, force_exit, NULL) == 0) pthread_detach(t);
    }
    return true;
}

/* LG's SDL subscribes to SAM's registerApp itself, but on `relaunch` it only raises the window
 * and drops the `parameters`, so a launcher link sent to the running app was lost. Subscribe
 * through the same libhelpers SDL uses, with SDL's payload, and tell SDL to skip its own; if
 * anything here fails SDL registers as before.
 *
 * Only on webOS 6 and later: the libhelpers symbols, the HContext layout and SDL's honouring of
 * the hint are proven on a C1 (webOS 6.5.3) and not on webOS 4.x, where an SDL that ignored the
 * hint would register twice. Elsewhere a launch is `argv[1]` only. */
#define TAKEOVER_MIN_WEBOS 6

static void register_lifecycle(void) {
    if (nj_webos_major() < TAKEOVER_MIN_WEBOS) return;
    static HContext ctx = { .callback = on_lifecycle, .multiple = 1 };
    void *h = dlopen("libhelpers.so.2", RTLD_NOW);
    if (!h) return;
    int (*call)(const char *, const char *, HContext *) =
        (int (*)(const char *, const char *, HContext *))dlsym(h, "HLunaServiceCall");
    h_message = (const char *(*)(void *))dlsym(h, "HLunaServiceMessage");
    const char *id = getenv("APPID");
    if (!call || !h_message || !id || strspn(id, "abcdefghijklmnopqrstuvwxyz0123456789.-_") != strlen(id))
        return;
    char payload[256];
    snprintf(payload, sizeof payload, "{\"id\" : \"%s\"}", id);
    if (call("luna://com.webos.applicationManager/registerApp", payload, &ctx) == 0)
        setenv("SDL_HINT_WEBOS_REGISTER_APP", "1", 1);
}

/* Where this INSTALL's runtime files live — `/tmp/nativestash-events.log` for the app users get,
 * `/tmp/io.github.pustal.nativestash.debug/nativestash-events.log` for a developer build installed beside it.
 *
 * The answer comes from Rust (`plx_runtime_path`, rust-modules/base/src/paths.rs) rather than from a
 * literal here, and that is the whole point: this file opens three logs before a single line of
 * Rust runs, and `crate::log` and the panic hook then append to two of them. Two definitions of
 * "where" — one in C, one in Rust — is the split-brain paths.rs documents at length: main.c would
 * truncate a log at /tmp while Rust wrote to another, and the crash report built afterwards would
 * be missing whichever half you did not look at. One resolver, asked twice, cannot disagree.
 *
 * Safe to call this early: the resolver touches nothing but its own lazily-initialised path and
 * must not log (it would re-enter that initialisation). If it ever fails — a path longer than the
 * buffer — the literal below keeps the behaviour every release so far has had, which is the right
 * fallback because the app users get is exactly the one whose root IS `/tmp`.
 *
 * Two static buffers are alternated per call. No current call site holds two results at once, so
 * this is cheap insurance for a future one rather than a live hazard. */
extern int plx_runtime_path(const char *name, char *out, size_t cap);

static const char *runtime_path(const char *name) {
    static char buf[2][256];
    static int slot = 0;
    char *b = buf[slot];
    slot ^= 1;
    if (plx_runtime_path(name, b, sizeof buf[0])) return b;
    snprintf(b, sizeof buf[0], "/tmp/%s", name);
    return b;
}

static int open_fd_0600(const char *path, int flags);

/* Open the event log TRUNCATED (fresh each launch, as `make run` and tests/run.py both assume)
 * but in APPEND mode, so every write lands at end-of-file.
 *
 * Both halves matter, and it used to be `fopen(…, "w")`, which gets only the first. A "w" stream
 * carries its own file offset, while Rust's `crate::log` opens the same path with O_APPEND — so
 * the two writers do not see each other's output and the C side writes back over lines the Rust
 * side has already appended. That is not theoretical: it ate the first two characters of the very
 * first Rust log line at boot ("surface: …" arrived as "rface: …"), which is exactly the kind of
 * corruption that makes a log untrustworthy at the moment you most need it — and it silently ate
 * whole lines whenever the C side wrote more than Rust had.
 *
 * Mode 0600 because this file records the server name, the LAN address, Plex Home profile names
 * and episode titles, and /tmp is world-readable. */
static FILE *open_event_log(void) {
    int fd = open_fd_0600(runtime_path("nativestash-events.log"), O_TRUNC | O_APPEND);
    return fd >= 0 ? fdopen(fd, "a") : NULL;
}

/* The other two log sinks, at the SAME 0600 — and they have to be opened this way rather than with
 * `fopen`, which creates 0666 & ~umask and gave both files mode 0644 on the television (measured
 * 2026-08-12, installing the v0.3.0 package). `/tmp` here is the SHARED system /tmp, mode 1777 in
 * both jail profiles, so 0644 means every co-resident process can read them. Neither is known to
 * carry a credential today — the crash log is a faulting PC and a /proc/self/maps line, stderr is
 * whatever aborts print — but "what this file happens to contain" is the wrong thing to depend on,
 * and it is the exact shape of this project's earlier token-in-a-world-readable-log incident.
 *
 * The fixed path lives in shared `/tmp`, so opening is also a security boundary: `O_NOFOLLOW`
 * rejects symlinks; `fstat` requires a regular file owned by this app uid; only after that check
 * may `fchmod` or a requested truncate touch the inode. */
static int open_fd_0600(const char *path, int flags) {
    const int truncate = flags & O_TRUNC;
    int fd = open(path, (flags & ~O_TRUNC) | O_WRONLY | O_CREAT | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK, 0600);
    if (fd < 0) return -1;
    struct stat st;
    if (fstat(fd, &st) != 0 || !S_ISREG(st.st_mode) || st.st_uid != geteuid()) {
        close(fd);
        return -1;
    }
    if (fchmod(fd, 0600) != 0 || (truncate && ftruncate(fd, 0) != 0)) {
        close(fd);
        return -1;
    }
    return fd;
}

int main(int argc, char **argv) {
    /* Sentry Native launches this executable with exactly one envelope path after the crashed
     * process is already beyond saving. Recognise and move it BEFORE opening (and truncating) any
     * ordinary app log, starting SDL, or arming another handler. A lookalike argument returns 0 and
     * proceeds as a normal launch; Rust validates the exact SDK directory, UUID and file type. */
    if (argc == 2 && nj_sentry_spool_external(argv[1])) return 0;
    if (argc == 2) nj_launch_params(argv[1]); /* ignores anything that is not a deep link */
    elogf = open_event_log();
    /* The crash handler's own descriptors, both opened BEFORE `install_crash_tracer` arms the
     * handler — so a signal can never reach code that has to open something first, which is the
     * one thing a fault inside the allocator would make impossible.
     *
     * A SEPARATE fd on the event log rather than `fileno(elogf)`, and the reason is ordering
     * rather than tidiness: the `FILE *` carries a buffer, and a raw write through the same
     * descriptor would jump the queue past anything still sitting in it. Two O_APPEND descriptors
     * on one file each land at end-of-file per write, so the handler's lines follow whatever the
     * stream has already flushed and nothing is interleaved mid-line. (Every `elogf` writer in
     * `src/starfish.c` does `fflush` immediately today, so there is nothing pending in practice —
     * but a crash tracer must not depend on that continuing to be true.) */
    int event_fd = open_fd_0600(runtime_path("nativestash-events.log"), O_APPEND);
    int crash_fd = open_fd_0600(runtime_path("nativestash-crash.log"), O_APPEND); /* append: keep prior crashes across relaunches */
    /* Written while allocation and ELF parsing are safe. The signal path then needs only numbers,
     * while the next launch can still pair a record with THIS executable after a deploy. */
    nj_crash_write_image_marker(crash_fd);
    /* stderr is redirected from the SAME verified descriptor. Re-opening by path with `freopen`
     * would reintroduce the symlink race that `open_fd_0600` just closed. */
    int stderr_fd = open_fd_0600(runtime_path("nativestash-stderr.log"), O_TRUNC | O_APPEND);
    if (stderr_fd >= 0) {
        if (dup2(stderr_fd, STDERR_FILENO) >= 0)
            fcntl(STDERR_FILENO, F_SETFD, FD_CLOEXEC);
        if (stderr_fd != STDERR_FILENO) close(stderr_fd);
    }
    nj_crash_install(event_fd, crash_fd);
    /* request BACK key delivery from the webOS access policy (before SDL init) */
    setenv("SDL_WEBOS_ACCESS_POLICY_KEYS_BACK", "true", 1);
    register_lifecycle();
    return nj_run(PMS_HOST, PMS_PORT);
}
