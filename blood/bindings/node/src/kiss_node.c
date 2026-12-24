// The N-API addon for Node.js, Bun and Deno over the C interface in ../../native.
//
// JavaScript engines parse JSON in highly optimized native code, so payloads cross this border as
// strings and ts/index.ts parses them. A function of the library that waits runs on a thread that
// has no other work, which hands its reply to the event loop. Everything else here runs on the
// thread of the loop.
#include <node_api.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include "kiss.h"

// The numbers of blood/bindings/native/reply.blood.
enum { FAULT = 0, DONE = 1, FAILED = 2, WRONG = 3, EMPTY = 4, ENDED = 5, UNKNOWN = 6 };

// What belongs to one JavaScript thread.
typedef struct {
  napi_threadsafe_function finish;
  // The jobs that keep the process alive.
  uint32_t pending;
  napi_ref session_class, events_class, mock_class;
} State;

typedef enum { OPEN, EXECUTE, PROMPT, WAIT_IDLE, WAIT_EVENTS, MOCK } Kind;

struct Events;

// A call that waits.
typedef struct Job {
  struct Job *next;
  Kind kind;
  State *state;
  napi_threadsafe_function finish;
  napi_deferred deferred;
  // Keeps the JavaScript object, and so its handle, until the end.
  napi_ref owner;
  struct Events *events;
  uint64_t handle;
  char *input, *more;
  size_t length, more_length;
  embed_KissReply reply;
  char *fault;
} Job;

typedef struct {
  uint64_t handle;
  // For a mock provider: the path of its catalog.
  char *path;
} Object;

typedef struct Waiter {
  napi_deferred deferred;
  struct Waiter *next;
} Waiter;

typedef struct Events {
  uint64_t handle;
  // The unanswered calls of nextJson, in their order.
  Waiter *first, *last;
  bool is_waiting;
} Events;

// ----- values ---------------------------------------------------------------

static napi_value undefined(napi_env env) {
  napi_value value;
  napi_get_undefined(env, &value);
  return value;
}

static napi_value string(napi_env env, const char *text, size_t length) {
  napi_value value;
  napi_create_string_utf8(env, text, length, &value);
  return value;
}

static napi_value make_error(napi_env env, const char *text, size_t length) {
  napi_value error;
  napi_create_error(env, string(env, "GenericFailure", NAPI_AUTO_LENGTH), string(env, text, length), &error);
  return error;
}

static napi_value throw_text(napi_env env, const char *text) {
  napi_throw(env, make_error(env, text, NAPI_AUTO_LENGTH));
  return NULL;
}

// A copy of a string argument, or NULL with a pending exception.
static char *take_string(napi_env env, napi_value value, size_t *length) {
  napi_valuetype type;
  napi_typeof(env, value, &type);
  if (type != napi_string) {
    throw_text(env, "expected a string: pass the text that ts/index.ts makes");
    return NULL;
  }
  napi_get_value_string_utf8(env, value, NULL, 0, length);
  char *text = malloc(*length + 1);
  if (!text) return (char *)throw_text(env, "out of memory");
  napi_get_value_string_utf8(env, value, text, *length + 1, length);
  return text;
}

static void *unwrap(napi_env env, napi_callback_info info, size_t count, napi_value *arguments, napi_value *self) {
  napi_value object;
  size_t given = count;
  napi_get_cb_info(env, info, &given, arguments, &object, NULL);
  void *native = NULL;
  if (napi_unwrap(env, object, &native) != napi_ok || !native) {
    throw_text(env, "this method belongs to an object of the kiss addon: call it on that object");
    return NULL;
  }
  if (self) *self = object;
  return native;
}

// The error of a reply that has no result, or NULL.
static napi_value reply_error(napi_env env, embed_KissReply reply, const char *fault) {
  if (reply.status == DONE) return NULL;
  if (reply.status == FAULT) {
    char text[1400];
    int length = snprintf(text, sizeof text, "the session stopped at an internal fault (%s). Create a new session", fault ? fault : "");
    return make_error(env, text, (size_t)length < sizeof text ? (size_t)length : sizeof text - 1);
  }
  if (reply.status == UNKNOWN) return make_error(env, "this session is over. Create a new session", NAPI_AUTO_LENGTH);
  if (reply.status == WRONG && reply.number > 0) {
    char text[2048];
    int length = snprintf(text, sizeof text, "%.*s at line 1 column %llu", (int)reply.length, (const char *)reply.text, (unsigned long long)reply.number);
    return make_error(env, text, (size_t)length < sizeof text ? (size_t)length : sizeof text - 1);
  }
  return make_error(env, reply.text ? (const char *)reply.text : "", reply.length);
}

// ----- jobs -----------------------------------------------------------------

static void end_session(uint64_t handle) {
  // Its state can be half changed, so nothing may wait for it any more.
  kiss_session_fail(handle);
  kiss_session_close(handle);
  kiss_session_release(handle);
}

static void *serve_session(void *argument) {
  uint64_t handle = *(uint64_t *)argument;
  free(argument);
  if (kiss_session_serve(handle) == FAULT) end_session(handle);
  blood_thread_leave();
  return NULL;
}

static void *serve_mock(void *argument) {
  uint64_t handle = *(uint64_t *)argument;
  free(argument);
  kiss_mock_serve(handle);
  blood_thread_leave();
  return NULL;
}

static bool start_thread(void *(*run)(void *), void *argument) {
  pthread_attr_t attributes;
  pthread_t thread;
  pthread_attr_init(&attributes);
  // The library runs whole agent turns here. Only the pages that it uses take memory.
  pthread_attr_setstacksize(&attributes, 8 * 1024 * 1024);
  pthread_attr_setdetachstate(&attributes, PTHREAD_CREATE_DETACHED);
  bool is_started = pthread_create(&thread, &attributes, run, argument) == 0;
  pthread_attr_destroy(&attributes);
  return is_started;
}

static bool serve(void *(*run)(void *), uint64_t handle) {
  uint64_t *argument = malloc(sizeof *argument);
  if (!argument) return false;
  *argument = handle;
  if (start_thread(run, argument)) return true;
  free(argument);
  return false;
}

// Runs a job and hands it to the event loop.
static void run_job(Job *job) {
  const uint8_t *input = (const uint8_t *)job->input;
  switch (job->kind) {
    case OPEN: job->reply = kiss_session_open(input, job->length); break;
    case EXECUTE: job->reply = kiss_session_execute(job->handle, input, job->length); break;
    case PROMPT: job->reply = kiss_session_prompt(job->handle, input, job->length, NULL, 0, 0); break;
    case WAIT_IDLE: job->reply.status = kiss_session_wait_idle(job->handle); break;
    case WAIT_EVENTS: job->reply.status = kiss_events_wait(job->handle); break;
    case MOCK: job->reply = kiss_mock_open(input, job->length, (const uint8_t *)job->more, job->more_length); break;
  }
  if (job->reply.status == FAULT) {
    job->fault = strdup(blood_last_trap_msg());
    if (job->kind == EXECUTE || job->kind == PROMPT || job->kind == WAIT_IDLE) end_session(job->handle);
  }
  // The session needs its thread before the program can use it.
  if (job->kind == OPEN && job->reply.status == DONE && !serve(serve_session, job->reply.number)) {
    kiss_session_release(job->reply.number);
    job->reply = (embed_KissReply){.status = FAULT};
    job->fault = strdup("no thread for the session");
  }
  if (job->kind == MOCK && job->reply.status == DONE) serve(serve_mock, job->reply.number);
  // A process that ends takes no more results. Then nobody waits for this one.
  napi_threadsafe_function finish = job->finish;
  if (napi_call_threadsafe_function(finish, job, napi_tsfn_blocking) == napi_ok) {
    napi_release_threadsafe_function(finish, napi_tsfn_release);
  }
}

// The threads for jobs. A job can wait for a long time, so none may stand behind another: whenever
// jobs are in the queue, one more thread is on its way to take the first of them. Most jobs are
// short, and then few threads do them all. A thread without a job stays for a moment, because a
// new one costs more than the job.
enum { IDLE_THREADS = 4, IDLE_SECONDS = 2 };

static struct {
  pthread_mutex_t lock;
  pthread_cond_t wake;
  Job *first, *last;
  uint32_t idle;
  // A thread was started or woken and has not looked at the queue yet.
  bool is_coming;
} pool = {.lock = PTHREAD_MUTEX_INITIALIZER, .wake = PTHREAD_COND_INITIALIZER};

static void *work(void *argument);

// Sends a thread to the queue, with the lock held. Answers false when the system has none.
static bool send_thread(void) {
  if (pool.is_coming) return true;
  if (pool.idle > 0) {
    pthread_cond_signal(&pool.wake);
  } else if (!start_thread(work, NULL)) {
    return false;
  }
  pool.is_coming = true;
  return true;
}

static void *work(void *argument) {
  (void)argument;
  pthread_mutex_lock(&pool.lock);
  pool.is_coming = false;
  for (;;) {
    if (!pool.first) {
      if (pool.idle >= IDLE_THREADS) break;
      struct timespec until;
      clock_gettime(CLOCK_REALTIME, &until);
      until.tv_sec += IDLE_SECONDS;
      pool.idle += 1;
      int waited = 0;
      while (!pool.is_coming && waited == 0) waited = pthread_cond_timedwait(&pool.wake, &pool.lock, &until);
      pool.idle -= 1;
      if (!pool.is_coming) break;
      pool.is_coming = false;
      continue;
    }
    Job *job = pool.first;
    pool.first = job->next;
    if (pool.first) {
      // Without another thread these jobs come after this one.
      send_thread();
    } else {
      pool.last = NULL;
    }
    pthread_mutex_unlock(&pool.lock);
    run_job(job);
    pthread_mutex_lock(&pool.lock);
  }
  pthread_mutex_unlock(&pool.lock);
  blood_thread_leave();
  return NULL;
}

static bool queue_job(Job *job) {
  pthread_mutex_lock(&pool.lock);
  bool is_taken = send_thread();
  if (is_taken) {
    if (pool.last) {
      pool.last->next = job;
    } else {
      pool.first = job;
    }
    pool.last = job;
  }
  pthread_mutex_unlock(&pool.lock);
  return is_taken;
}

static void free_job(napi_env env, Job *job) {
  if (job->owner && env) napi_delete_reference(env, job->owner);
  kiss_free(job->reply.text);
  free(job->input);
  free(job->more);
  free(job->fault);
  free(job);
}

static State *state_of(napi_env env) {
  State *state = NULL;
  napi_get_instance_data(env, (void **)&state);
  return state;
}

static Job *new_job(napi_env env, Kind kind, napi_value owner, uint64_t handle) {
  Job *job = calloc(1, sizeof *job);
  if (!job) return NULL;
  job->kind = kind;
  job->state = state_of(env);
  job->finish = job->state->finish;
  job->handle = handle;
  if (owner) napi_create_reference(env, owner, 1, &job->owner);
  return job;
}

// Gives a job to a thread. The process stays alive until its end.
static bool start_job(napi_env env, Job *job) {
  napi_acquire_threadsafe_function(job->finish);
  if (!queue_job(job)) {
    napi_release_threadsafe_function(job->finish, napi_tsfn_release);
    return false;
  }
  if (job->state->pending++ == 0) napi_ref_threadsafe_function(env, job->finish);
  return true;
}

static napi_value promise_for(napi_env env, Job *job) {
  napi_value promise;
  napi_create_promise(env, &job->deferred, &promise);
  if (!start_job(env, job)) {
    napi_reject_deferred(env, job->deferred, make_error(env, "the system has no thread for this call. End other work of the process", NAPI_AUTO_LENGTH));
    free_job(env, job);
  }
  return promise;
}

static void pump_events(napi_env env, Events *events, napi_value owner);

static napi_value new_object(napi_env env, napi_ref class_reference, void *native) {
  napi_value class_value, external, object = NULL;
  napi_get_reference_value(env, class_reference, &class_value);
  napi_create_external(env, native, NULL, NULL, &external);
  napi_new_instance(env, class_value, 1, &external, &object);
  return object;
}

static void finish_job(napi_env env, napi_value callback, void *context, void *data) {
  (void)callback;
  (void)context;
  Job *job = data;
  if (!env) {
    free_job(NULL, job);
    return;
  }
  if (--job->state->pending == 0) napi_unref_threadsafe_function(env, job->finish);
  if (job->kind == WAIT_EVENTS) {
    napi_value owner;
    napi_get_reference_value(env, job->owner, &owner);
    job->events->is_waiting = false;
    pump_events(env, job->events, owner);
    free_job(env, job);
    return;
  }
  napi_value error = reply_error(env, job->reply, job->fault);
  if (error) {
    napi_reject_deferred(env, job->deferred, error);
    free_job(env, job);
    return;
  }
  napi_value result = undefined(env);
  if (job->kind == EXECUTE) result = string(env, (const char *)job->reply.text, job->reply.length);
  if (job->kind == OPEN || job->kind == MOCK) {
    Object *native = calloc(1, sizeof *native);
    native->handle = job->reply.number;
    if (job->kind == MOCK) {
      native->path = strndup((const char *)job->reply.text, job->reply.length);
    }
    result = new_object(env, job->kind == OPEN ? job->state->session_class : job->state->mock_class, native);
  }
  napi_resolve_deferred(env, job->deferred, result);
  free_job(env, job);
}

// ----- classes --------------------------------------------------------------

// Only this file makes objects, with an external value that holds the native part.
static napi_value construct(napi_env env, napi_callback_info info, napi_finalize finalize) {
  napi_value argument, self;
  size_t count = 1;
  napi_get_cb_info(env, info, &count, &argument, &self, NULL);
  napi_valuetype type = napi_undefined;
  if (count == 1) napi_typeof(env, argument, &type);
  if (type != napi_external) {
    napi_throw_error(env, NULL, "Class contains no `constructor`, can not new it!");
    return NULL;
  }
  void *native;
  napi_get_value_external(env, argument, &native);
  napi_wrap(env, self, native, finalize, NULL, NULL);
  return self;
}

static void drop_session(napi_env env, void *data, void *hint) {
  (void)env;
  (void)hint;
  // Accepted prompts still run to their end.
  kiss_session_release(((Object *)data)->handle);
  free(data);
}

static napi_value construct_session(napi_env env, napi_callback_info info) { return construct(env, info, drop_session); }

static napi_value session_create(napi_env env, napi_callback_info info) {
  napi_value argument;
  size_t count = 1, length;
  napi_get_cb_info(env, info, &count, &argument, NULL, NULL);
  char *options = take_string(env, argument, &length);
  if (!options) return NULL;
  Job *job = new_job(env, OPEN, NULL, 0);
  job->input = options;
  job->length = length;
  return promise_for(env, job);
}

// A method with one text that waits.
static napi_value session_text_job(napi_env env, napi_callback_info info, Kind kind) {
  napi_value argument, self;
  Object *session = unwrap(env, info, 1, &argument, &self);
  if (!session) return NULL;
  size_t length;
  char *text = take_string(env, argument, &length);
  if (!text) return NULL;
  Job *job = new_job(env, kind, self, session->handle);
  job->input = text;
  job->length = length;
  return promise_for(env, job);
}

static napi_value session_execute(napi_env env, napi_callback_info info) { return session_text_job(env, info, EXECUTE); }
static napi_value session_prompt(napi_env env, napi_callback_info info) { return session_text_job(env, info, PROMPT); }

static napi_value session_submit(napi_env env, napi_callback_info info) {
  napi_value argument;
  Object *session = unwrap(env, info, 1, &argument, NULL);
  if (!session) return NULL;
  size_t length;
  char *text = take_string(env, argument, &length);
  if (!text) return NULL;
  embed_KissReply reply = kiss_session_submit(session->handle, (const uint8_t *)text, length, 0);
  free(text);
  napi_value error = reply_error(env, reply, reply.status == FAULT ? blood_last_trap_msg() : NULL);
  if (reply.status == FAULT) end_session(session->handle);
  if (error) napi_throw(env, error);
  kiss_free(reply.text);
  return undefined(env);
}

static napi_value session_events(napi_env env, napi_callback_info info) {
  Object *session = unwrap(env, info, 0, NULL, NULL);
  if (!session) return NULL;
  embed_KissReply reply = kiss_events_open(session->handle);
  napi_value error = reply_error(env, reply, reply.status == FAULT ? blood_last_trap_msg() : NULL);
  kiss_free(reply.text);
  if (error) {
    napi_throw(env, error);
    return NULL;
  }
  Events *events = calloc(1, sizeof *events);
  events->handle = reply.number;
  return new_object(env, state_of(env)->events_class, events);
}

static napi_value session_abort(napi_env env, napi_callback_info info) {
  Object *session = unwrap(env, info, 0, NULL, NULL);
  if (session) kiss_session_abort(session->handle);
  return undefined(env);
}

static napi_value session_wait_idle(napi_env env, napi_callback_info info) {
  napi_value self;
  Object *session = unwrap(env, info, 0, NULL, &self);
  return session ? promise_for(env, new_job(env, WAIT_IDLE, self, session->handle)) : NULL;
}

static napi_value session_close(napi_env env, napi_callback_info info) {
  Object *session = unwrap(env, info, 0, NULL, NULL);
  if (session) kiss_session_close(session->handle);
  return undefined(env);
}

static void drop_events(napi_env env, void *data, void *hint) {
  (void)env;
  (void)hint;
  kiss_events_release(((Events *)data)->handle);
  free(data);
}

static napi_value construct_events(napi_env env, napi_callback_info info) { return construct(env, info, drop_events); }

// Answers the calls of nextJson in their order. When no event is there, one thread waits for it.
static void pump_events(napi_env env, Events *events, napi_value owner) {
  while (events->first && !events->is_waiting) {
    embed_KissReply reply = kiss_events_next(events->handle);
    if (reply.status == EMPTY) {
      Job *job = new_job(env, WAIT_EVENTS, owner, events->handle);
      job->events = events;
      events->is_waiting = start_job(env, job);
      if (events->is_waiting) return;
      free_job(env, job);
    }
    Waiter *waiter = events->first;
    events->first = waiter->next;
    if (!events->first) events->last = NULL;
    napi_value result;
    if (reply.status == DONE) {
      result = string(env, (const char *)reply.text, reply.length);
    } else {
      napi_get_null(env, &result);
    }
    napi_resolve_deferred(env, waiter->deferred, result);
    kiss_free(reply.text);
    free(waiter);
  }
}

static napi_value events_next(napi_env env, napi_callback_info info) {
  napi_value self, promise;
  Events *events = unwrap(env, info, 0, NULL, &self);
  if (!events) return NULL;
  Waiter *waiter = calloc(1, sizeof *waiter);
  napi_create_promise(env, &waiter->deferred, &promise);
  if (events->last) {
    events->last->next = waiter;
  } else {
    events->first = waiter;
  }
  events->last = waiter;
  pump_events(env, events, self);
  return promise;
}

static void drop_mock(napi_env env, void *data, void *hint) {
  (void)env;
  (void)hint;
  Object *mock = data;
  kiss_mock_release(mock->handle);
  free(mock->path);
  free(mock);
}

static napi_value construct_mock(napi_env env, napi_callback_info info) { return construct(env, info, drop_mock); }

static napi_value mock_start(napi_env env, napi_callback_info info) {
  napi_value arguments[2];
  size_t count = 2, length, more_length;
  napi_get_cb_info(env, info, &count, arguments, NULL, NULL);
  char *directory = take_string(env, arguments[0], &length);
  if (!directory) return NULL;
  char *script = take_string(env, arguments[1], &more_length);
  if (!script) {
    free(directory);
    return NULL;
  }
  Job *job = new_job(env, MOCK, NULL, 0);
  job->input = directory;
  job->length = length;
  job->more = script;
  job->more_length = more_length;
  return promise_for(env, job);
}

static napi_value mock_path(napi_env env, napi_callback_info info) {
  Object *mock = unwrap(env, info, 0, NULL, NULL);
  if (!mock) return NULL;
  if (!mock->path) return throw_text(env, "the mock provider was already stopped");
  return string(env, mock->path, NAPI_AUTO_LENGTH);
}

static napi_value mock_requests(napi_env env, napi_callback_info info) {
  Object *mock = unwrap(env, info, 0, NULL, NULL);
  if (!mock) return NULL;
  embed_KissReply reply = kiss_mock_requests(mock->handle);
  napi_value bodies = reply.status == DONE ? string(env, (const char *)reply.text, reply.length) : string(env, "[]", 2);
  kiss_free(reply.text);
  return bodies;
}

static napi_value mock_stop(napi_env env, napi_callback_info info) {
  Object *mock = unwrap(env, info, 0, NULL, NULL);
  if (!mock) return NULL;
  kiss_mock_release(mock->handle);
  free(mock->path);
  mock->path = NULL;
  return undefined(env);
}

// ----- the module -----------------------------------------------------------

static napi_property_descriptor method(const char *name, napi_callback run) {
  return (napi_property_descriptor){.utf8name = name, .method = run, .attributes = napi_default_method};
}

static napi_property_descriptor factory(const char *name, napi_callback run) {
  return (napi_property_descriptor){.utf8name = name, .method = run, .attributes = napi_default_method | napi_static};
}

static void add_class(napi_env env, napi_value exports, const char *name, napi_callback constructor, size_t count,
                      const napi_property_descriptor *members, napi_ref *reference) {
  napi_value class_value;
  napi_define_class(env, name, NAPI_AUTO_LENGTH, constructor, NULL, count, members, &class_value);
  napi_create_reference(env, class_value, 1, reference);
  napi_set_named_property(env, exports, name, class_value);
}

static void drop_state(napi_env env, void *data, void *hint) {
  (void)env;
  (void)hint;
  // Threads that still run have their own share of the function.
  napi_release_threadsafe_function(((State *)data)->finish, napi_tsfn_abort);
  free(data);
}

NAPI_MODULE_INIT(/* env, exports */) {
  State *state = calloc(1, sizeof *state);
  if (!state) return throw_text(env, "out of memory");
  napi_create_threadsafe_function(env, NULL, NULL, string(env, "kiss", NAPI_AUTO_LENGTH), 0, 1, NULL, NULL, NULL, finish_job, &state->finish);
  // An idle session does not keep the process alive.
  napi_unref_threadsafe_function(env, state->finish);
  napi_set_instance_data(env, state, drop_state, NULL);

  const napi_property_descriptor session[] = {
      factory("create", session_create),         method("executeJson", session_execute),
      method("prompt", session_prompt),          method("promptDetached", session_submit),
      method("events", session_events),          method("abort", session_abort),
      method("waitIdle", session_wait_idle),     method("close", session_close),
  };
  const napi_property_descriptor events[] = {method("nextJson", events_next)};
  const napi_property_descriptor mock[] = {
      factory("start", mock_start),
      method("requestsJson", mock_requests),
      method("stop", mock_stop),
      {.utf8name = "catalogPath", .getter = mock_path, .attributes = napi_default},
  };
  add_class(env, exports, "NativeSession", construct_session, sizeof session / sizeof *session, session, &state->session_class);
  add_class(env, exports, "NativeEventStream", construct_events, 1, events, &state->events_class);
  add_class(env, exports, "MockProvider", construct_mock, sizeof mock / sizeof *mock, mock, &state->mock_class);
  return exports;
}
