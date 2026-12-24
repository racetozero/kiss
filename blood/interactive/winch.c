/* Tells about a changed size of the terminal window. `std.sys.Signals` cannot watch SIGWINCH, so a
 * handler writes one byte to a pipe, and the run loop waits for the pipe like for any other input. */
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <string.h>
#include <unistd.h>

static int winch_pipe[2] = {-1, -1};

static void on_winch(int signal) {
  (void)signal;
  int saved = errno;
  /* A full pipe already says that the size changed. */
  if (write(winch_pipe[1], "", 1) < 0) {
  }
  errno = saved;
}

/* The descriptor that is readable after a change, or -1. The process calls this once. */
int kw_open(void) {
  if (winch_pipe[0] >= 0) return winch_pipe[0];
  if (pipe(winch_pipe) != 0) return -1;
  for (int i = 0; i < 2; i++) {
    fcntl(winch_pipe[i], F_SETFD, FD_CLOEXEC);
    fcntl(winch_pipe[i], F_SETFL, O_NONBLOCK);
  }
  struct sigaction action;
  memset(&action, 0, sizeof action);
  action.sa_handler = on_winch;
  action.sa_flags = SA_RESTART;
  sigemptyset(&action.sa_mask);
  sigaction(SIGWINCH, &action, NULL);
  return winch_pipe[0];
}

/* Forgets the changes so far. */
void kw_clear(void) {
  char bytes[64];
  while (read(winch_pipe[0], bytes, sizeof bytes) > 0) {
  }
}
