/* What the screen waits for: keys, a changed size of the window, and the bell that other tasks ring
 * after they sent a message.
 *
 * A flag says what happened, and a byte in a pipe wakes the screen, but only while it sleeps and wants
 * to know. `std.sync.wait_any` can wait for the same, but it looks again every second and wakes the pool
 * each time, and `std.sys.Signals` cannot watch SIGWINCH.
 *
 * A thread of its own reads the keys, as in the Rust program. For each character of a paste, the kernel
 * wakes whatever watches the terminal, and a plain `read` costs it least. */
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* The flags; the same numbers as in `run.blood`. */
enum { RING = 1, WINDOW = 2, KEYS = 4 };

static int wake_pipe[2] = {-1, -1};
/* What happened and was not answered yet, and what the sleeping screen wants to know. */
static atomic_int pending, wanted;

static pthread_mutex_t keys_lock = PTHREAD_MUTEX_INITIALIZER;
static uint8_t *keys;
/* The bytes from `keys_from` to `keys_len` wait for the screen. */
static size_t keys_from, keys_len, keys_cap;
static int keys_ended;
/* The screen has the start of a paste, so nothing but a `~` can mean anything to it. */
static atomic_int in_paste;

/* A signal handler calls this too. The order of the two flags is the reverse of `kw_listen`, so one of
 * both sides always sees the other. */
static void tell(int what) {
  if (atomic_fetch_or(&pending, what) & what) return;
  /* A full pipe already says what one more byte would say. */
  if ((atomic_load(&wanted) & what) && write(wake_pipe[1], "", 1) < 0) return;
}

static void on_winch(int signal) {
  (void)signal;
  int saved = errno;
  tell(WINDOW);
  errno = saved;
}

/* Keeps `len` bytes for the screen. No memory counts as the end of the input. */
static int keep(const uint8_t *bytes, size_t len) {
  pthread_mutex_lock(&keys_lock);
  if (keys_len + len > keys_cap) {
    size_t cap = keys_cap ? keys_cap * 2 : 4096;
    uint8_t *more = realloc(keys, cap);
    if (more != NULL) {
      keys = more;
      keys_cap = cap;
    } else {
      len = 0;
    }
  }
  if (len > 0) memcpy(keys + keys_len, bytes, len);
  keys_len += len;
  keys_ended = len == 0;
  int is_silent = len > 0 && atomic_load(&in_paste) && memchr(bytes, '~', len) == NULL;
  pthread_mutex_unlock(&keys_lock);
  if (!is_silent) tell(KEYS);
  return len > 0;
}

static void *read_keys(void *unused) {
  uint8_t bytes[1024];
  for (;;) {
    ssize_t n = read(0, bytes, sizeof bytes);
    if (n < 0 && errno == EINTR) continue;
    if (!keep(bytes, n > 0 ? (size_t)n : 0)) return unused;
  }
}

/* Starts to listen, once in a process. Answers 0, or the error number. */
int kw_open(void) {
  if (wake_pipe[0] >= 0) return 0;
  if (pipe(wake_pipe) != 0) return errno;
  for (int i = 0; i < 2; i++) {
    fcntl(wake_pipe[i], F_SETFD, FD_CLOEXEC);
    fcntl(wake_pipe[i], F_SETFL, O_NONBLOCK);
  }
  struct sigaction action;
  memset(&action, 0, sizeof action);
  action.sa_handler = on_winch;
  action.sa_flags = SA_RESTART;
  sigemptyset(&action.sa_mask);
  sigaction(SIGWINCH, &action, NULL);

  /* Signals go to the other threads. */
  sigset_t all, before;
  sigfillset(&all);
  pthread_sigmask(SIG_SETMASK, &all, &before);
  pthread_t reader;
  int error = pthread_create(&reader, NULL, read_keys, NULL);
  if (error == 0) pthread_detach(reader);
  pthread_sigmask(SIG_SETMASK, &before, NULL);
  return error;
}

/* Says that a message was sent. */
void kw_ring(void) { tell(RING); }

/* Which of `what` happened. */
int kw_peek(int what) { return atomic_load(&pending) & what; }

/* From now on each of `what` makes the answered descriptor readable. Look with `kw_peek` before you
 * sleep on it, for what happened before. */
int kw_listen(int what) {
  atomic_store(&wanted, what);
  return wake_pipe[0];
}

/* Ends the listening, and answers which of `what` happened. The bell and the window are forgotten with
 * that; keys stay until somebody reads them. */
int kw_take(int what) {
  char bytes[16];
  atomic_store(&wanted, 0);
  while (read(wake_pipe[0], bytes, sizeof bytes) == sizeof bytes) {
  }
  return atomic_fetch_and(&pending, ~(what & (RING | WINDOW))) & what;
}

/* Whether the bytes that `kw_keys` gave end inside a paste. */
void kw_paste(int is_inside) { atomic_store(&in_paste, is_inside); }

/* Moves up to `room` bytes of the keyboard to `out` and answers how many, or -1 at the end of the
 * input. */
int64_t kw_keys(uint8_t *out, uint64_t room) {
  pthread_mutex_lock(&keys_lock);
  size_t n = keys_len - keys_from < room ? keys_len - keys_from : room;
  int64_t answer = n == 0 && keys_ended ? -1 : (int64_t)n;
  if (n > 0) memcpy(out, keys + keys_from, n);
  keys_from += n;
  if (keys_from == keys_len) {
    keys_from = keys_len = 0;
    atomic_fetch_and(&pending, ~KEYS);
    if (keys_cap > 65536) {
      free(keys);
      keys = NULL;
      keys_cap = 0;
    }
  }
  pthread_mutex_unlock(&keys_lock);
  return answer;
}
