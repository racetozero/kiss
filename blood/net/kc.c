/* One HTTP exchange at a time over a curl multi handle. The multi handle keeps its connections
 * between exchanges, so a caller that reuses a `kc` reuses its connection. Nothing here blocks:
 * the caller waits on the sockets `kc_socks` lists and then calls `kc_step`. */
#ifdef __linux__
#define _GNU_SOURCE /* memmem */
#endif
#define CURL_DISABLE_TYPECHECK
#include <curl/curl.h>
#undef curl_easy_setopt
#undef curl_easy_getinfo
#undef curl_multi_setopt
#include <dirent.h>
#include <dlfcn.h>
#include <pthread.h>
#include <signal.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/stat.h>
#include <unistd.h>

#define KC_SOCKS 16

struct bytes { char *data; size_t len, cap, from; };

struct kc {
  CURLM *multi;
  CURL *easy;
  struct curl_slist *headers, *pins;
  char *pin; /* for the next request: HOST:PORT:ADDRESS[,ADDRESS] */
  struct bytes head, body, up;
  int32_t up_open, up_paused;
  int32_t fds[KC_SOCKS], masks[KC_SOCKS]; /* a mask carries its row's birth number above bit 1 */
  int32_t socks, births;
  int32_t code; /* -1 while running, then the CURLcode */
  int32_t h2;   /* the connection agreed on HTTP/2 */
  int32_t ended; /* the server ended its stream */
  int64_t timer_ms;
  char error[CURL_ERROR_SIZE];
};

struct kc_opts {
  int64_t connect_ms, total_ms;
  int32_t http1, http2_only, websocket, has_body, stream_body;
};

/* libcurl and the libraries it brings cost 4 ms and 4 MB, and many runs never connect. So it loads
 * with the first connection, and the names below call it through this table. */
#define CURL_CALLS(X) \
  X(curl_easy_cleanup) X(curl_easy_getinfo) X(curl_easy_init) X(curl_easy_pause) \
  X(curl_easy_recv) X(curl_easy_send) X(curl_easy_setopt) X(curl_easy_strerror) \
  X(curl_global_init) X(curl_multi_add_handle) X(curl_multi_cleanup) X(curl_multi_info_read) \
  X(curl_multi_init) X(curl_multi_remove_handle) X(curl_multi_setopt) \
  X(curl_multi_socket_action) X(curl_multi_timeout) X(curl_slist_append) X(curl_slist_free_all)
#define FIELD(name) __typeof__(name) *name;
#define LOAD(name) if (!(*(void **)&found.name = dlsym(so, #name))) return;
struct curl_calls { CURL_CALLS(FIELD) };
static struct curl_calls lib;

static pthread_once_t once = PTHREAD_ONCE_INIT;
static int loaded;
static void init(void) {
#ifdef __APPLE__
  void *so = dlopen("/usr/lib/libcurl.4.dylib", RTLD_LAZY);
#elif !defined __GLIBC__
  /* A program for musl is static, so it cannot load a library. `scripts/build_kiss_blood.py` links
   * libcurl into it. */
#undef LOAD
#define LOAD(name) found.name = name;
  void *so = &lib;
#else
  void *so = dlopen("libcurl.so.4", RTLD_LAZY);
  /* Debian has this one with GnuTLS wherever Git is installed. */
  if (!so) so = dlopen("libcurl-gnutls.so.4", RTLD_LAZY);
#endif
#ifndef __APPLE__
  /* The TLS libraries write to a socket that the server may have closed. macOS has an option of the
   * socket for this. A signal handler of the caller stays. */
  struct sigaction now;
  if (!sigaction(SIGPIPE, NULL, &now) && now.sa_handler == SIG_DFL) signal(SIGPIPE, SIG_IGN);
#endif
  if (!so) return;
  struct curl_calls found;
  CURL_CALLS(LOAD)
  lib = found;
  loaded = 1;
  lib.curl_global_init(CURL_GLOBAL_DEFAULT);
  /* `on_log` needs the frames of HTTP/2. curl 8.3 and later can show them. */
#if defined __APPLE__ || defined __GLIBC__
  CURLcode (*trace)(const char *) = (CURLcode(*)(const char *))dlsym(so, "curl_global_trace");
#else
  CURLcode (*trace)(const char *) = curl_global_trace;
#endif
  if (trace) trace("http/2");
}

#define curl_easy_cleanup lib.curl_easy_cleanup
#define curl_easy_getinfo lib.curl_easy_getinfo
#define curl_easy_init lib.curl_easy_init
#define curl_easy_pause lib.curl_easy_pause
#define curl_easy_recv lib.curl_easy_recv
#define curl_easy_send lib.curl_easy_send
#define curl_easy_setopt lib.curl_easy_setopt
#define curl_easy_strerror lib.curl_easy_strerror
#define curl_global_init lib.curl_global_init
#define curl_multi_add_handle lib.curl_multi_add_handle
#define curl_multi_cleanup lib.curl_multi_cleanup
#define curl_multi_info_read lib.curl_multi_info_read
#define curl_multi_init lib.curl_multi_init
#define curl_multi_remove_handle lib.curl_multi_remove_handle
#define curl_multi_setopt lib.curl_multi_setopt
#define curl_multi_socket_action lib.curl_multi_socket_action
#define curl_multi_timeout lib.curl_multi_timeout
#define curl_slist_append lib.curl_slist_append
#define curl_slist_free_all lib.curl_slist_free_all

static int push(struct bytes *b, const char *p, size_t n) {
  if (b->from == b->len) b->from = b->len = 0;
  if (b->len + n > b->cap) {
    size_t cap = b->cap ? b->cap : 4096;
    while (cap < b->len + n) cap *= 2;
    char *d = realloc(b->data, cap);
    if (!d) return 0;
    b->data = d;
    b->cap = cap;
  }
  memcpy(b->data + b->len, p, n);
  b->len += n;
  return 1;
}

static size_t on_body(char *p, size_t s, size_t n, void *u) {
  return push(&((struct kc *)u)->body, p, s * n) ? s * n : 0;
}

static size_t pull(struct bytes *b, uint8_t *out, size_t n);

/* Feeds a streamed request body; pauses the upload while the caller has nothing to send. */
static size_t on_read(char *p, size_t s, size_t n, void *u) {
  struct kc *k = u;
  size_t got = pull(&k->up, (uint8_t *)p, s * n);
  if (got || !k->up_open) return got;
  k->up_paused = 1;
  return CURL_READFUNC_PAUSE;
}

/* A new status line starts a new head, so a redirect's or a proxy's head never leaks through. */
static size_t on_head(char *p, size_t s, size_t n, void *u) {
  struct kc *k = u;
  if (s * n >= 5 && !memcmp(p, "HTTP/", 5)) k->head.len = k->head.from = 0;
  return push(&k->head, p, s * n) ? s * n : 0;
}

static int on_sock(CURL *e, curl_socket_t fd, int what, void *u, void *own) {
  struct kc *k = u;
  int32_t i = 0;
  (void)e;
  (void)own;
  while (i < k->socks && k->fds[i] != fd) i++;
  if (what == CURL_POLL_REMOVE) {
    if (i < k->socks) {
      k->socks--;
      k->fds[i] = k->fds[k->socks];
      k->masks[i] = k->masks[k->socks];
    }
    return 0;
  }
  if (i == KC_SOCKS) return -1;
  if (i == k->socks) {
    k->socks++;
    k->births = (k->births + 1) & 0xffffff;
    k->masks[i] = k->births << 2;
  }
  k->fds[i] = (int32_t)fd;
  k->masks[i] = (k->masks[i] & ~3) | (what & 3); /* 1 read, 2 write, 3 both */
  return 0;
}

/* curl names the protocol that TLS agreed on only in its log. A new choice replaces the old one. */
static int on_log(CURL *e, curl_infotype kind, char *p, size_t n, void *u) {
  (void)e;
  if (kind != CURLINFO_TEXT) return 0;
  /* curl waits for the end of our body even when the server has ended the reply. */
  if (memmem(p, n, "<- FRAME[", 9) && memmem(p, n, "eos=1", 5)) ((struct kc *)u)->ended = 1;
  if (n >= 4 && !memcmp(p, "ALPN", 4))
    ((struct kc *)u)->h2 = memmem(p, n, "accepted", 8) && memmem(p, n, "h2", 2);
  return 0;
}

/* curl calls this on a ready connection, before it sends the request. */
static int on_ready(void *u, char *ip, char *local, int port, int local_port) {
  (void)ip, (void)local, (void)port, (void)local_port;
  return ((struct kc *)u)->h2 ? CURL_PREREQFUNC_OK : CURL_PREREQFUNC_ABORT;
}

static int on_timer(CURLM *m, long ms, void *u) {
  (void)m;
  ((struct kc *)u)->timer_ms = ms;
  return 0;
}

struct kc *kc_new(void) {
  pthread_once(&once, init);
  struct kc *k = loaded ? calloc(1, sizeof *k) : NULL;
  if (!k) return NULL;
  k->multi = curl_multi_init();
  k->code = -1;
  k->timer_ms = -1;
  curl_multi_setopt(k->multi, CURLMOPT_SOCKETFUNCTION, on_sock);
  curl_multi_setopt(k->multi, CURLMOPT_SOCKETDATA, k);
  curl_multi_setopt(k->multi, CURLMOPT_TIMERFUNCTION, on_timer);
  curl_multi_setopt(k->multi, CURLMOPT_TIMERDATA, k);
  curl_multi_setopt(k->multi, CURLMOPT_MAXCONNECTS, 1L);
  return k;
}

void kc_end(struct kc *k) {
  if (k->easy) {
    curl_multi_remove_handle(k->multi, k->easy);
    curl_easy_cleanup(k->easy);
    k->easy = NULL;
  }
  curl_slist_free_all(k->headers);
  curl_slist_free_all(k->pins);
  k->headers = k->pins = NULL;
  k->head.len = k->head.from = k->body.len = k->body.from = k->up.len = k->up.from = 0;
  k->up_open = k->up_paused = 0;
  /* One large reply must not stay allocated for the life of the connection. */
  if (k->body.cap > 65536) {
    free(k->body.data);
    memset(&k->body, 0, sizeof k->body);
  }
}

void kc_free(struct kc *k) {
  kc_end(k);
  curl_multi_cleanup(k->multi);
  free(k->head.data);
  free(k->body.data);
  free(k->up.data);
  free(k->pin);
  free(k);
}

/* The next request uses these addresses for this host and asks no name server. */
void kc_pin(struct kc *k, const char *entry) {
  free(k->pin);
  k->pin = strdup(entry);
}

/* The roots that a request trusts, by the rules of rustls-native-certs, which the Rust client uses:
 * the certificates in the named file and in every file of the named directories, or else the ones
 * of the system. Mozilla's roots serve only when there are none at all, as in a small container. */
extern const char kc_mozilla_roots[];
static const char BEGIN[] = "-----BEGIN CERTIFICATE-----", END[] = "-----END CERTIFICATE-----";

/* Adds the certificates of a file, and answers how many it has. */
static int add_certificates(struct bytes *out, const char *path) {
  struct stat about;
  FILE *f = stat(path, &about) == 0 && S_ISREG(about.st_mode) ? fopen(path, "rbe") : NULL;
  if (!f) return 0;
  struct bytes all = {0};
  char part[16384];
  size_t n;
  while ((n = fread(part, 1, sizeof part, f))) push(&all, part, n);
  fclose(f);
  int count = 0;
  const char *p = all.data, *stop = all.data + all.len;
  while (p && (p = memmem(p, (size_t)(stop - p), BEGIN, sizeof BEGIN - 1))) {
    const char *last = memmem(p, (size_t)(stop - p), END, sizeof END - 1);
    if (!last) break;
    last += sizeof END - 1;
    /* A file is often in one of the directories too, and the LibreSSL of macOS refuses a list that
     * has a certificate twice. */
    int again = out->len && memmem(out->data, out->len, p, (size_t)(last - p)) != NULL;
    count += again || (push(out, p, (size_t)(last - p)) && push(out, "\n", 1));
    p = last;
  }
  free(all.data);
  return count;
}

/* `dirs` has a colon between two directories. */
static void add_directories(struct bytes *out, const char *dirs) {
  char *list = strdup(dirs), *rest = NULL;
  for (char *dir = list ? strtok_r(list, ":", &rest) : NULL; dir; dir = strtok_r(NULL, ":", &rest)) {
    DIR *d = opendir(dir);
    if (!d) continue;
    for (struct dirent *entry; (entry = readdir(d));) {
      char path[4096];
      if (snprintf(path, sizeof path, "%s/%s", dir, entry->d_name) < (int)sizeof path) add_certificates(out, path);
    }
    closedir(d);
  }
  free(list);
}

struct roots {
  struct roots *next;
  const char *file, *dirs; /* what the caller named */
  const char *path;        /* curl can read this file itself */
  struct bytes pem;
};

static const struct roots *roots_for(const char *file, const char *dirs) {
  static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
  static struct roots *known;
  pthread_mutex_lock(&lock);
  struct roots *r = known;
  while (r && (strcmp(r->file, file) || strcmp(r->dirs, dirs))) r = r->next;
  if (!r && (r = calloc(1, sizeof *r))) {
    r->file = strdup(file);
    r->dirs = strdup(dirs);
#ifndef __APPLE__
    if (!*file && !*dirs) {
      static const char *const files[] = {
        "/etc/ssl/certs/ca-certificates.crt", "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem", "/etc/pki/tls/certs/ca-bundle.crt",
        "/etc/ssl/ca-bundle.pem", "/etc/pki/tls/cacert.pem", "/etc/ssl/cert.pem", "/opt/etc/ssl/certs/ca-certificates.crt",
        "/etc/ssl/certs/cacert.pem"};
      for (size_t i = 0; i < sizeof files / sizeof *files && !*file; i++)
        if (!access(files[i], F_OK)) file = files[i];
      dirs = "/etc/ssl/certs:/etc/pki/tls/certs:/etc/security/certificates";
      if (add_certificates(&r->pem, file)) dirs = "";
    } else
#endif
    add_certificates(&r->pem, file);
    if (r->pem.len && !*dirs) {
      r->path = strdup(file);
      free(r->pem.data);
      memset(&r->pem, 0, sizeof r->pem);
    } else {
      add_directories(&r->pem, dirs);
      if (!r->pem.len) push(&r->pem, kc_mozilla_roots, strlen(kc_mozilla_roots));
    }
    r->next = known;
    known = r;
  }
  pthread_mutex_unlock(&lock);
  return r;
}

static void trust(CURL *e, const char *file, const char *dirs) {
#ifdef __APPLE__
  if (!*file && !*dirs) return; /* curl asks the system */
#endif
  const struct roots *r = roots_for(file, dirs);
  if (!r) return;
  struct curl_blob pem = {r->pem.data, r->pem.len, CURL_BLOB_NOCOPY};
  curl_easy_setopt(e, CURLOPT_CAINFO, r->path);
  curl_easy_setopt(e, CURLOPT_PROXY_CAINFO, r->path);
  curl_easy_setopt(e, CURLOPT_CAPATH, NULL);
  curl_easy_setopt(e, CURLOPT_PROXY_CAPATH, NULL);
  if (r->path) return;
  curl_easy_setopt(e, CURLOPT_CAINFO_BLOB, &pem);
  curl_easy_setopt(e, CURLOPT_PROXY_CAINFO_BLOB, &pem);
}

/* `headers` holds one header per line. `body` must stay in place until `kc_end`. An empty `proxy`
 * means a direct connection, and empty CA paths mean the system's roots. */
int32_t kc_begin(struct kc *k, const char *url, const char *method, const char *headers,
                 const char *proxy, const char *ca_file, const char *ca_dir,
                 const uint8_t *body, size_t body_len, const struct kc_opts *o) {
  kc_end(k);
  CURL *e = k->easy = curl_easy_init();
  if (!e) return -1;
  k->code = -1;
  k->ended = 0;
  k->error[0] = 0;
  while (*headers) {
    const char *end = strchr(headers, '\n');
    size_t n = end ? (size_t)(end - headers) : strlen(headers);
    char *line = strndup(headers, n);
    if (line) k->headers = curl_slist_append(k->headers, line);
    free(line);
    headers += n + (end ? 1 : 0);
  }
  /* curl calls a body without a type a form. Like reqwest, send no type then. */
  int typed = 0;
  for (struct curl_slist *h = k->headers; h; h = h->next) typed |= !strncasecmp(h->data, "content-type:", 13);
  if (!typed) k->headers = curl_slist_append(k->headers, "Content-Type:");
  if (k->pin) {
    k->pins = curl_slist_append(NULL, k->pin);
    free(k->pin);
    k->pin = NULL;
    curl_easy_setopt(e, CURLOPT_RESOLVE, k->pins);
  }
  curl_easy_setopt(e, CURLOPT_URL, url);
  curl_easy_setopt(e, CURLOPT_NOSIGNAL, 1L);
  curl_easy_setopt(e, CURLOPT_NOPROGRESS, 1L);
  curl_easy_setopt(e, CURLOPT_TCP_NODELAY, 1L);
  curl_easy_setopt(e, CURLOPT_TCP_KEEPALIVE, 1L);
  curl_easy_setopt(e, CURLOPT_ERRORBUFFER, k->error);
  curl_easy_setopt(e, CURLOPT_HTTPHEADER, k->headers);
  curl_easy_setopt(e, CURLOPT_WRITEFUNCTION, on_body);
  curl_easy_setopt(e, CURLOPT_WRITEDATA, k);
  curl_easy_setopt(e, CURLOPT_HEADERFUNCTION, on_head);
  curl_easy_setopt(e, CURLOPT_HEADERDATA, k);
  curl_easy_setopt(e, CURLOPT_SUPPRESS_CONNECT_HEADERS, 1L);
  curl_easy_setopt(e, CURLOPT_CONNECTTIMEOUT_MS, (long)o->connect_ms);
  curl_easy_setopt(e, CURLOPT_TIMEOUT_MS, (long)o->total_ms);
  curl_easy_setopt(e, CURLOPT_HTTP_VERSION,
                   (long)(o->http1 ? CURL_HTTP_VERSION_1_1 : CURL_HTTP_VERSION_2TLS));
  if (o->http2_only) {
    curl_easy_setopt(e, CURLOPT_VERBOSE, 1L);
    curl_easy_setopt(e, CURLOPT_DEBUGFUNCTION, on_log);
    curl_easy_setopt(e, CURLOPT_DEBUGDATA, k);
    curl_easy_setopt(e, CURLOPT_PREREQFUNCTION, on_ready);
    curl_easy_setopt(e, CURLOPT_PREREQDATA, k);
  }
  /* Set both, so that curl never applies its own reading of the environment. */
  curl_easy_setopt(e, CURLOPT_PROXY, proxy);
  curl_easy_setopt(e, CURLOPT_NOPROXY, "");
  trust(e, ca_file, ca_dir);
  if (o->websocket) {
    curl_easy_setopt(e, CURLOPT_CONNECT_ONLY, 1L);
  } else {
    if (o->stream_body) {
      k->up_open = 1;
      push(&k->up, (const char *)body, body_len);
      curl_easy_setopt(e, CURLOPT_POST, 1L);
      curl_easy_setopt(e, CURLOPT_READFUNCTION, on_read);
      curl_easy_setopt(e, CURLOPT_READDATA, k);
    } else if (o->has_body) {
      curl_easy_setopt(e, CURLOPT_POST, 1L);
      curl_easy_setopt(e, CURLOPT_POSTFIELDS, body);
      curl_easy_setopt(e, CURLOPT_POSTFIELDSIZE_LARGE, (curl_off_t)body_len);
    }
    if (!strcmp(method, "HEAD")) curl_easy_setopt(e, CURLOPT_NOBODY, 1L);
    else curl_easy_setopt(e, CURLOPT_CUSTOMREQUEST, method);
  }
  CURLMcode rc = curl_multi_add_handle(k->multi, e);
  return rc == CURLM_OK ? 0 : (int32_t)rc;
}

void kc_upload(struct kc *k, const uint8_t *p, size_t n);

/* Handles readiness on `fd` (mask 1 read, 2 write), or an elapsed timer when `fd` is -1. */
void kc_step(struct kc *k, int32_t fd, int32_t mask) {
  int running = 0, left = 0;
  long timer = -1;
  if (k->up_paused) {
    /* curl 8.5 (Ubuntu 24.04) reads nothing more after a frame of HTTP/2 while an upload is paused.
     * `on_read` pauses it again at once when there is still nothing to send. */
    k->up_paused = 0;
    curl_easy_pause(k->easy, CURLPAUSE_CONT);
  }
  curl_multi_socket_action(k->multi, fd < 0 ? CURL_SOCKET_TIMEOUT : fd, fd < 0 ? 0 : mask, &running);
  /* curl tells `on_timer` only about a new time. A timer that `kc_upload` set, or one that ended a
   * moment too early, would leave curl waiting for a time that we no longer know, so ask. */
  curl_multi_timeout(k->multi, &timer);
  k->timer_ms = timer;
  if (k->ended && k->up_open) kc_upload(k, NULL, 0);
  CURLMsg *m;
  while ((m = curl_multi_info_read(k->multi, &left)))
    if (m->msg == CURLMSG_DONE && m->easy_handle == k->easy) k->code = (int32_t)m->data.result;
}

int32_t kc_code(const struct kc *k) { return k->code; }
int64_t kc_timer(const struct kc *k) { return k->timer_ms; }

int32_t kc_socks(const struct kc *k, int32_t *fds, size_t n, int32_t *masks, size_t m) {
  int32_t i = 0;
  for (; i < k->socks && (size_t)i < n && (size_t)i < m; i++) {
    fds[i] = k->fds[i];
    masks[i] = k->masks[i];
  }
  return i;
}

static size_t pull(struct bytes *b, uint8_t *out, size_t n) {
  size_t have = b->len - b->from;
  if (n > have) n = have;
  memcpy(out, b->data + b->from, n);
  b->from += n;
  return n;
}

size_t kc_body_len(const struct kc *k) { return k->body.len - k->body.from; }
size_t kc_head_len(const struct kc *k) { return k->head.len - k->head.from; }
size_t kc_body(struct kc *k, uint8_t *out, size_t n) { return n ? pull(&k->body, out, n) : 0; }
size_t kc_head(struct kc *k, uint8_t *out, size_t n) { return n ? pull(&k->head, out, n) : 0; }

int32_t kc_status(const struct kc *k) {
  long status = 0;
  if (k->easy) curl_easy_getinfo(k->easy, CURLINFO_RESPONSE_CODE, &status);
  return (int32_t)status;
}

/* Whether the reply came over HTTP/2. The connection stays that way for the next request. */
int32_t kc_http2(struct kc *k) {
  long version = 0;
  if (k->easy) curl_easy_getinfo(k->easy, CURLINFO_HTTP_VERSION, &version);
  return k->h2 = version == CURL_HTTP_VERSION_2_0;
}

size_t kc_error(const struct kc *k, uint8_t *out, size_t n) {
  const char *why = k->error[0] ? k->error : curl_easy_strerror((CURLcode)k->code);
  size_t len = strlen(why);
  if (len > n) len = n;
  memcpy(out, why, len);
  return len;
}

/* Adds bytes to a streamed body, or ends it when `n` is 0. */
void kc_upload(struct kc *k, const uint8_t *p, size_t n) {
  if (n) push(&k->up, (const char *)p, n);
  else k->up_open = 0;
  if (k->up_paused) {
    k->up_paused = 0;
    curl_easy_pause(k->easy, CURLPAUSE_CONT);
    k->timer_ms = 0;
  }
}

/* The raw stream of a WebSocket connection. Both answer the byte count, 0 when the call would
 * block, -1 at the end of the stream, and -2 on an error. */
int64_t kc_ws_send(struct kc *k, const uint8_t *p, size_t n) {
  size_t sent = 0;
  CURLcode rc = curl_easy_send(k->easy, p, n, &sent);
  return rc == CURLE_OK ? (int64_t)sent : rc == CURLE_AGAIN ? 0 : -2;
}

int64_t kc_ws_recv(struct kc *k, uint8_t *p, size_t n) {
  size_t got = 0;
  CURLcode rc = curl_easy_recv(k->easy, p, n, &got);
  if (rc == CURLE_AGAIN) return 0;
  if (rc != CURLE_OK) return -2;
  return got ? (int64_t)got : -1;
}

int32_t kc_ws_fd(const struct kc *k) {
  curl_socket_t fd = CURL_SOCKET_BAD;
  curl_easy_getinfo(k->easy, CURLINFO_ACTIVESOCKET, &fd);
  return (int32_t)fd;
}

#if defined __APPLE__ && defined __x86_64__
/* On Intel Macs, Blood 0.0.22 calls the old forms of these functions, which fill another
 * `struct stat`, so nothing would be a directory. The names in a program win over those of the
 * system, and the C header gives the new forms. */
int old_fstat(int fd, struct stat *out) __asm("_fstat");
int old_fstat(int fd, struct stat *out) { return fstat(fd, out); }
int old_lstat(const char *path, struct stat *out) __asm("_lstat");
int old_lstat(const char *path, struct stat *out) { return lstat(path, out); }
int old_fstatat(int fd, const char *path, struct stat *out, int flags) __asm("_fstatat");
int old_fstatat(int fd, const char *path, struct stat *out, int flags) { return fstatat(fd, path, out, flags); }
#endif

#ifdef __APPLE__
#include <CoreFoundation/CoreFoundation.h>
#include <stdio.h>

/* Writes "host:port" of the proxy that System Settings names for "HTTP" or "HTTPS", and answers its
 * length, or 0. The frameworks load here, not at launch, because most runs never ask. */
static size_t read_proxy(const char *kind, char *out, size_t n) {
  void *sc = dlopen("/System/Library/Frameworks/SystemConfiguration.framework/SystemConfiguration", RTLD_LAZY);
  void *cf = dlopen("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation", RTLD_LAZY);
  if (!sc || !cf) return 0;
  CFDictionaryRef (*copy)(const void *) = (CFDictionaryRef(*)(const void *))dlsym(sc, "SCDynamicStoreCopyProxies");
  __typeof__(&CFDictionaryGetValue) get = (__typeof__(&CFDictionaryGetValue))dlsym(cf, "CFDictionaryGetValue");
  __typeof__(&CFStringCreateWithCString) str = (__typeof__(&CFStringCreateWithCString))dlsym(cf, "CFStringCreateWithCString");
  __typeof__(&CFNumberGetValue) num = (__typeof__(&CFNumberGetValue))dlsym(cf, "CFNumberGetValue");
  __typeof__(&CFStringGetCString) text = (__typeof__(&CFStringGetCString))dlsym(cf, "CFStringGetCString");
  __typeof__(&CFRelease) release = (__typeof__(&CFRelease))dlsym(cf, "CFRelease");
  if (!copy || !get || !str || !num || !text || !release) return 0;
  CFDictionaryRef all = copy(NULL);
  if (!all) return 0;
  const void *found[3];
  const char *const suffix[3] = {"Enable", "Proxy", "Port"};
  for (int i = 0; i < 3; i++) {
    char name[32];
    snprintf(name, sizeof name, "%s%s", kind, suffix[i]);
    CFStringRef key = str(NULL, name, kCFStringEncodingUTF8);
    found[i] = key ? get(all, key) : NULL;
    if (key) release(key);
  }
  int32_t on = 0, port = 0;
  char host[256] = "";
  size_t len = 0;
  if (found[0] && num(found[0], kCFNumberSInt32Type, &on) && on == 1 && found[1] &&
      text(found[1], host, sizeof host, kCFStringEncodingUTF8) && host[0]) {
    char full[272];
    if (found[2] && num(found[2], kCFNumberSInt32Type, &port)) snprintf(full, sizeof full, "%s:%d", host, port);
    else snprintf(full, sizeof full, "%s", host);
    len = strlen(full);
    if (len > n) len = 0;
    memcpy(out, full, len);
  }
  release(all);
  return len;
}

/* Both answers hold for the whole run, as in the Rust client. */
static char proxies[2][272];
static size_t proxy_len[2];
static pthread_once_t proxy_once = PTHREAD_ONCE_INIT;
static void read_proxies(void) {
  proxy_len[0] = read_proxy("HTTP", proxies[0], sizeof proxies[0]);
  proxy_len[1] = read_proxy("HTTPS", proxies[1], sizeof proxies[1]);
}

size_t kc_system_proxy(const char *kind, uint8_t *out, size_t n) {
  pthread_once(&proxy_once, read_proxies);
  int i = !strcmp(kind, "HTTPS");
  size_t len = proxy_len[i] <= n ? proxy_len[i] : 0;
  memcpy(out, proxies[i], len);
  return len;
}
#else
size_t kc_system_proxy(const char *kind, uint8_t *out, size_t n) {
  (void)kind, (void)out, (void)n;
  return 0;
}
#endif
