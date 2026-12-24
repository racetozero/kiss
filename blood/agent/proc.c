/* Starts a shell command in its own process group, with no input, two output pipes, and one
 * descriptor that becomes readable when the command itself has ended. Nothing here waits, except
 * `kp_reap`, which the caller uses after that descriptor is readable. */
#ifdef __linux__
#define _GNU_SOURCE
#endif
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <spawn.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>
#ifdef __APPLE__
#include <sys/event.h>
#else
#include <sys/syscall.h>
#endif

extern char **environ;

static int cloexec_pipe(int p[2]) {
#ifdef __linux__
  if (pipe2(p, O_CLOEXEC)) return errno;
#else
  if (pipe(p)) return errno;
  fcntl(p[0], F_SETFD, FD_CLOEXEC);
  fcntl(p[1], F_SETFD, FD_CLOEXEC);
#endif
  fcntl(p[0], F_SETFL, O_NONBLOCK);
  return 0;
}

/* A descriptor that is readable once `pid` has ended, or -1 when the system has none (Linux
 * before 5.3). The caller then learns about the end only from `kp_reap`. */
static int exit_descriptor(pid_t pid) {
#ifdef __APPLE__
  int q = kqueue();
  if (q < 0) return -1;
  fcntl(q, F_SETFD, FD_CLOEXEC);
  struct kevent e;
  EV_SET(&e, pid, EVFILT_PROC, EV_ADD, NOTE_EXIT, 0, 0);
  if (kevent(q, &e, 1, NULL, 0, NULL) < 0) {
    /* The command has ended already, so the queue gets an event that is ready now. */
    EV_SET(&e, 1, EVFILT_USER, EV_ADD, 0, 0, 0);
    kevent(q, &e, 1, NULL, 0, NULL);
    EV_SET(&e, 1, EVFILT_USER, 0, NOTE_TRIGGER, 0, 0);
    kevent(q, &e, 1, NULL, 0, NULL);
  }
  return q;
#elif defined(SYS_pidfd_open)
  return (int)syscall(SYS_pidfd_open, pid, 0);
#else
  return -1;
#endif
}

/* `args` holds `len` bytes: the program and its arguments, each with a NUL after it. `extra` is
 * one more `NAME=value` for the environment, or empty. Fills `out` with the process ID, the two
 * pipes and the exit descriptor. Returns 0 or an errno. */
int32_t kp_spawn(const uint8_t *args, size_t len, const char *cwd, const char *extra, int32_t *out, size_t slots) {
  if (slots < 4) return EINVAL;
  size_t argc = 0, envc = 0;
  for (size_t i = 0; i < len; i++) argc += !args[i];
  while (environ && environ[envc]) envc++;
  char **argv = calloc(argc + 1, sizeof *argv);
  char **env = calloc(envc + 2, sizeof *env);
  int o[2] = {-1, -1}, e[2] = {-1, -1};
  int failure = argv && env ? 0 : ENOMEM;
  if (!failure) {
    const char *at = (const char *)args;
    for (size_t i = 0; i < argc; i++, at += strlen(at) + 1) argv[i] = (char *)at;
    if (envc) memcpy(env, environ, envc * sizeof *env);
    if (*extra) env[envc] = (char *)extra;
    failure = cloexec_pipe(o);
  }
  if (!failure) failure = cloexec_pipe(e);
  if (!failure) {
    posix_spawn_file_actions_t files;
    posix_spawnattr_t attributes;
    sigset_t none, broken_pipe;
    short flags = POSIX_SPAWN_SETPGROUP | POSIX_SPAWN_SETSIGMASK | POSIX_SPAWN_SETSIGDEF;
#ifdef __APPLE__
    /* Another thread can be between its `pipe` and `fcntl`, so nothing else is inherited. */
    flags |= POSIX_SPAWN_CLOEXEC_DEFAULT;
#endif
    posix_spawn_file_actions_init(&files);
    posix_spawnattr_init(&attributes);
    sigemptyset(&none);
    sigemptyset(&broken_pipe);
    sigaddset(&broken_pipe, SIGPIPE);
    posix_spawnattr_setflags(&attributes, flags);
    posix_spawnattr_setpgroup(&attributes, 0);
    posix_spawnattr_setsigmask(&attributes, &none);
    posix_spawnattr_setsigdefault(&attributes, &broken_pipe);
    posix_spawn_file_actions_addopen(&files, 0, "/dev/null", O_RDONLY, 0);
    posix_spawn_file_actions_adddup2(&files, o[1], 1);
    posix_spawn_file_actions_adddup2(&files, e[1], 2);
    failure = posix_spawn_file_actions_addchdir_np(&files, cwd);
    pid_t pid = 0;
    if (!failure) failure = posix_spawnp(&pid, argv[0], &files, &attributes, argv, env);
    posix_spawn_file_actions_destroy(&files);
    posix_spawnattr_destroy(&attributes);
    out[0] = (int32_t)pid;
    out[1] = o[0];
    out[2] = e[0];
    if (!failure) out[3] = exit_descriptor(pid);
  }
  if (o[1] >= 0) close(o[1]);
  if (e[1] >= 0) close(e[1]);
  if (failure) {
    if (o[0] >= 0) close(o[0]);
    if (e[0] >= 0) close(e[0]);
  }
  free(argv);
  free(env);
  return failure;
}

/* The exit code of an ended command, or -1 when a signal ended it. */
int32_t kp_reap(int32_t pid) {
  int status = 0;
  while (waitpid(pid, &status, 0) < 0) {
    if (errno != EINTR) return -1;
  }
  return WIFEXITED(status) ? WEXITSTATUS(status) : -1;
}

/* Ends the process group `pid`, and the command itself unless it was reaped. macOS signals the
 * members one at a time. A killed child can wake its shell before the shell gets the signal, so
 * `a; b` could start `b`. Stopping the group first makes that much less likely. */
void kp_kill(int32_t pid, int32_t is_reaped) {
#ifdef __APPLE__
  killpg(pid, SIGSTOP);
#endif
  killpg(pid, SIGKILL);
  if (!is_reaped) kill(pid, SIGKILL);
}

/* The directory that macOS gives each user for temporary files, or 0 bytes when there is none. */
uint64_t kp_temp(uint8_t *out, size_t size) {
#ifdef __APPLE__
  size_t n = confstr(_CS_DARWIN_USER_TEMP_DIR, (char *)out, size);
  if (n > 1 && n <= size) return n - 1;
#else
  (void)out;
  (void)size;
#endif
  return 0;
}
