/* Starts a tool server as the leader of its own process group, with pipes on its standard input
 * and output, and ends that group. The pipes are non-blocking on our side; the caller waits. */
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

/* Held from the first pipe to the fork, so that no other child gets a copy of these pipes: a copy
 * would hide the end of a server from us. */
static pthread_mutex_t starting = PTHREAD_MUTEX_INITIALIZER;

/* Splits `count` texts that each end in a zero byte. */
static char **split(const uint8_t *text, uint32_t count) {
  char **list = calloc(count + 1, sizeof *list);
  if (!list) return NULL;
  char *p = (char *)text;
  for (uint32_t i = 0; i < count; i++) {
    list[i] = p;
    p += strlen(p) + 1;
  }
  return list;
}

/* What execvp does, but with the search path of the child: `paths` holds every full name to try.
 * Only functions that are safe after fork are called here. */
static int run(char **paths, char **argv, char **shell, char **env) {
  int why = ENOENT;
  for (char **path = paths; *path; path++) {
    execve(*path, argv, env);
    if (errno == ENOEXEC) {
      shell[1] = *path;
      execve("/bin/sh", shell, env);
      return errno;
    }
    if (errno == EACCES) why = EACCES;
    else if (errno != ENOENT && errno != ENOTDIR && errno != ESTALE && errno != ENODEV && errno != ETIMEDOUT) return errno;
  }
  return why;
}

/* Answers the process id, or minus an errno. `fds` gets the end that writes to the child and the
 * end that reads from it. `cwd` may be empty. */
int32_t mcp_spawn(const uint8_t *paths, size_t paths_len, uint32_t path_count, const uint8_t *args, size_t args_len,
                  uint32_t arg_count, const uint8_t *env, size_t env_len, uint32_t env_count, const char *cwd,
                  int32_t *fds, size_t fds_len) {
  (void)paths_len, (void)args_len, (void)env_len, (void)fds_len;
  int in[2] = {-1, -1}, out[2] = {-1, -1}, fault[2] = {-1, -1};
  char **tries = split(paths, path_count), **argv = split(args, arg_count), **envp = split(env, env_count);
  /* sh PATH ARG..., for a script without an interpreter line. */
  char **shell = calloc(arg_count + 3, sizeof *shell);
  int32_t answer = -ENOMEM;
  if (!tries || !argv || !envp || !shell) goto done;
  shell[0] = "/bin/sh";
  for (uint32_t i = 1; i < arg_count; i++) shell[i + 1] = argv[i];
  pthread_mutex_lock(&starting);
  if (pipe(in) || pipe(out) || pipe(fault)) {
    answer = -errno;
    pthread_mutex_unlock(&starting);
    goto done;
  }
  /* dup2 clears the flag on the two copies that the child keeps. */
  for (int i = 0; i < 2; i++) {
    fcntl(in[i], F_SETFD, FD_CLOEXEC);
    fcntl(out[i], F_SETFD, FD_CLOEXEC);
    fcntl(fault[i], F_SETFD, FD_CLOEXEC);
  }
  sigset_t all, before;
  sigfillset(&all);
  pthread_sigmask(SIG_SETMASK, &all, &before);
  pid_t pid = fork();
  if (pid == 0) {
    int why = 0;
    setpgid(0, 0);
    for (int s = 1; s < NSIG; s++)
      if (s != SIGKILL && s != SIGSTOP) {
        struct sigaction now;
        if (!sigaction(s, NULL, &now) && (now.sa_handler != SIG_IGN || s == SIGPIPE)) signal(s, SIG_DFL);
      }
    sigset_t none;
    sigemptyset(&none);
    sigprocmask(SIG_SETMASK, &none, NULL);
    if (dup2(in[0], 0) < 0 || dup2(out[1], 1) < 0) why = errno;
    if (!why && *cwd && chdir(cwd)) why = errno;
    if (!why) why = run(tries, argv, shell, envp);
    ssize_t ignored = write(fault[1], &why, sizeof why);
    (void)ignored;
    _exit(127);
  }
  int fork_error = errno;
  pthread_mutex_unlock(&starting);
  pthread_sigmask(SIG_SETMASK, &before, NULL);
  if (pid < 0) {
    answer = -fork_error;
    goto done;
  }
  setpgid(pid, pid);
  close(fault[1]);
  fault[1] = -1;
  /* The pipe closes without a byte when exec replaces the child. */
  int why = 0;
  ssize_t n;
  do n = read(fault[0], &why, sizeof why);
  while (n < 0 && errno == EINTR);
  if (n > 0) {
    waitpid(pid, NULL, 0);
    answer = -why;
    goto done;
  }
  fcntl(in[1], F_SETFL, O_NONBLOCK);
  fcntl(out[0], F_SETFL, O_NONBLOCK);
  fds[0] = in[1];
  fds[1] = out[0];
  in[1] = out[0] = -1;
  answer = (int32_t)pid;
done:
  for (int i = 0; i < 2; i++) {
    if (in[i] >= 0) close(in[i]);
    if (out[i] >= 0) close(out[i]);
    if (fault[i] >= 0) close(fault[i]);
  }
  free(tries);
  free(argv);
  free(envp);
  free(shell);
  return answer;
}

/* The bytes that were read, 0 at the end, -1 when there are none yet, or -2 on an error. */
int64_t mcp_read(int32_t fd, uint8_t *out, size_t n) {
  ssize_t got;
  do got = read(fd, out, n);
  while (got < 0 && errno == EINTR);
  if (got >= 0) return got;
  return errno == EAGAIN || errno == EWOULDBLOCK ? -1 : -2;
}

/* The bytes that were written, 0 when the pipe is full, or minus an errno. A closed pipe must not
 * end this process, so its signal is held back and taken away. */
int64_t mcp_write(int32_t fd, const uint8_t *p, size_t n) {
  sigset_t pipe_only, before, waiting;
  sigemptyset(&pipe_only);
  sigaddset(&pipe_only, SIGPIPE);
  pthread_sigmask(SIG_BLOCK, &pipe_only, &before);
  ssize_t put;
  do put = write(fd, p, n);
  while (put < 0 && errno == EINTR);
  int why = errno;
  if (put < 0 && why == EPIPE && !sigpending(&waiting) && sigismember(&waiting, SIGPIPE)) {
    int taken;
    sigwait(&pipe_only, &taken);
  }
  pthread_sigmask(SIG_SETMASK, &before, NULL);
  if (put >= 0) return put;
  return why == EAGAIN || why == EWOULDBLOCK ? 0 : -(int64_t)why;
}

void mcp_close(int32_t fd) { close(fd); }

/* Whether the child has ended; it is then reaped, so ask only until the answer is 1. */
int32_t mcp_ended(int32_t pid) {
  pid_t got;
  do got = waitpid(pid, NULL, WNOHANG);
  while (got < 0 && errno == EINTR);
  return got != 0;
}

/* Signals the whole group of `pid`. */
void mcp_signal(int32_t pid, int32_t sig) { killpg(pid, sig); }

/* Kills the group and reaps its leader, which takes no longer than the system needs to end it. */
void mcp_kill(int32_t pid) {
  killpg(pid, SIGKILL);
  while (waitpid(pid, NULL, 0) < 0 && errno == EINTR) {
  }
}
