"""The Blood library behind :mod:`kiss_sdk`.

The library ``libkiss`` has a C interface (``blood/bindings/native``) and this module calls it with
``ctypes``, so one wheel serves every Python version. The classes here have the names and the
behavior of the native extension of the Rust package.

Asynchrony: a function of the library that waits runs on a daemon thread, which hands its result to
the event loop. The loop itself never waits, and ``ctypes`` releases the interpreter lock during a
call.
"""

from __future__ import annotations

import asyncio
import ctypes
import json
import sys
import threading
from collections.abc import AsyncIterator, Awaitable, Callable
from enum import IntEnum
from pathlib import Path
from queue import SimpleQueue
from typing import Any, NoReturn

__version__ = '0.0.51'


class KissError(Exception):
    """Something that the agent could not do. The text is for the user."""


# -- the library ------------------------------------------------------


class _Reply(ctypes.Structure):
    """``KissReply`` in ``blood/bindings/native/reply.blood``."""

    _fields_ = [
        ('status', ctypes.c_uint32),
        ('number', ctypes.c_uint64),
        ('text', ctypes.c_void_p),
        ('length', ctypes.c_uint64),
    ]


class _Status(IntEnum):
    FAULT = 0
    DONE = 1
    FAILED = 2
    WRONG = 3
    EMPTY = 4
    ENDED = 5
    UNKNOWN = 6


_library = ctypes.CDLL(
    str(
        Path(__file__).with_name(
            'libkiss.dylib' if sys.platform == 'darwin' else 'libkiss.so'
        )
    )
)
_HANDLE = ctypes.c_uint64
_TEXT = (ctypes.c_char_p, ctypes.c_size_t)
for _name, _arguments, _result in (
    ('kiss_free', (ctypes.c_void_p,), None),
    ('kiss_session_open', _TEXT, _Reply),
    ('kiss_session_serve', (_HANDLE,), ctypes.c_uint32),
    ('kiss_session_execute', (_HANDLE, *_TEXT), _Reply),
    ('kiss_session_prompt', (_HANDLE, *_TEXT, *_TEXT, ctypes.c_uint32), _Reply),
    ('kiss_session_submit', (_HANDLE, *_TEXT, ctypes.c_uint32), _Reply),
    ('kiss_session_queue', (_HANDLE, *_TEXT, ctypes.c_uint32), _Reply),
    ('kiss_session_wait_idle', (_HANDLE,), ctypes.c_uint32),
    ('kiss_session_abort', (_HANDLE,), None),
    ('kiss_session_close', (_HANDLE,), None),
    ('kiss_session_fail', (_HANDLE,), None),
    ('kiss_session_release', (_HANDLE,), None),
    ('kiss_events_open', (_HANDLE,), _Reply),
    ('kiss_events_next', (_HANDLE,), _Reply),
    ('kiss_events_wait', (_HANDLE,), ctypes.c_uint32),
    ('kiss_events_release', (_HANDLE,), None),
    ('kiss_mock_open', (*_TEXT, *_TEXT), _Reply),
    ('kiss_mock_serve', (_HANDLE,), ctypes.c_uint32),
    ('kiss_mock_requests', (_HANDLE,), _Reply),
    ('kiss_mock_release', (_HANDLE,), None),
    ('blood_last_trap_msg', (), ctypes.c_char_p),
):
    _function = _library[_name]
    _function.argtypes = _arguments
    _function.restype = _result
    # An attribute, so that the calls below find the function without a lookup by name.
    setattr(_library, _name, _function)


def _take_text(reply: _Reply) -> str:
    if not reply.text:
        return ''
    text = ctypes.string_at(reply.text, reply.length)
    _library.kiss_free(reply.text)
    return text.decode()


class _Fault(KissError):
    """A call ended at a fault of the library. The text says where."""

    def __init__(self) -> None:
        super().__init__((_library.blood_last_trap_msg() or b'').decode(errors='replace'))


def _checked(reply: _Reply) -> str:
    """The text of a reply, or the exception that it stands for."""
    if reply.status == _Status.FAULT:
        raise _Fault
    text = _take_text(reply)
    if reply.status == _Status.FAILED:
        raise KissError(text)
    if reply.status == _Status.WRONG:
        raise ValueError(text)
    if reply.status == _Status.UNKNOWN:
        raise KissError('this session is over. Create a new session')
    return text


# -- threads for the calls that wait ----------------------------------

_Job = tuple[asyncio.AbstractEventLoop, asyncio.Future[Any], Callable[[], Any]]

# Threads without work, by their queues. A thread that finds enough others here ends.
_idle: list[SimpleQueue[_Job]] = []
_MAX_IDLE = 8


def _finish(future: asyncio.Future[Any], result: Any, error: Exception | None) -> None:
    if future.done():
        return
    if error is None:
        future.set_result(result)
    else:
        future.set_exception(error)


def _work(jobs: SimpleQueue[_Job]) -> None:
    while True:
        loop, future, call = jobs.get()
        result: Any = None
        error: Exception | None = None
        try:
            result = call()
        except Exception as raised:
            error = raised
        is_needed = len(_idle) < _MAX_IDLE
        if is_needed:
            _idle.append(jobs)
        try:
            loop.call_soon_threadsafe(_finish, future, result, error)
        except RuntimeError:
            pass  # The loop is closed, so nobody waits any more.
        # An idle thread must not keep the session of its last job alive.
        del loop, future, call, result, error
        if not is_needed:
            return


def _start(call: Callable[[], Any]) -> asyncio.Future[Any]:
    """Runs a call that waits on a thread, and gives its result to the running event loop."""
    loop = asyncio.get_running_loop()
    future: asyncio.Future[Any] = loop.create_future()
    try:
        jobs = _idle.pop()
    except IndexError:
        jobs = SimpleQueue()
        # A daemon does not keep the process alive, as the tasks of the Rust package do not.
        threading.Thread(target=_work, args=(jobs,), name='kiss', daemon=True).start()
    jobs.put((loop, future, call))
    return future


# -- values -----------------------------------------------------------


def _plain(value: Any) -> Any:
    """``value`` as something that JSON can hold.

    Accepts ``None``, ``bool``, ``int``, ``float``, ``str``, and any sequence or mapping of those.
    Anything else is a ``TypeError`` naming the offending type, because silently stringifying an
    unknown object would produce a command the agent cannot act on.
    """
    if value is None or isinstance(value, (bool, str)):
        return value
    if isinstance(value, int) and -(2**63) <= value < 2**64:
        return int(value)
    if isinstance(value, float):
        if value - value != 0:
            raise TypeError('JSON cannot represent NaN or infinity')
        return value
    if isinstance(value, dict):
        for key in value:
            if not isinstance(key, str):
                raise TypeError('JSON object keys must be strings')
        return {key: _plain(item) for key, item in value.items()}
    try:
        items = iter(value)
    except TypeError:
        raise TypeError(f'cannot convert {type(value).__name__} to JSON') from None
    return [_plain(item) for item in items]


def _encode(value: Any) -> bytes:
    return json.dumps(_plain(value), ensure_ascii=False, separators=(',', ':')).encode()


def _wrong_type(name: str, value: object, expected: str) -> NoReturn:
    raise TypeError(
        f"'{name}' must be {expected}, got {type(value).__name__}: pass {expected}"
    )


def _check_text(name: str, value: object) -> bytes:
    if not isinstance(value, str):
        _wrong_type(name, value, 'a string')
    return value.encode()


def _options(options: dict[str, Any]) -> bytes:
    """The options object of ``blood/bindings/native/wire.blood``."""
    if not isinstance(options, dict):
        _wrong_type('options', options, 'a dictionary')
    given: dict[str, Any] = {
        key: value for key, value in options.items() if value is not None
    }
    sent: dict[str, Any] = {}
    for name, key in (
        ('cwd', 'cwd'),
        ('model', 'model'),
        ('provider', 'provider'),
        ('api_key', 'apiKey'),
        ('models_file', 'modelsFile'),
        ('system_prompt', 'systemPrompt'),
        ('append_system_prompt', 'appendSystemPrompt'),
        ('session_dir', 'sessionDir'),
        ('session_name', 'sessionName'),
        ('thinking_level', 'thinkingLevel'),
        ('session', 'session'),
    ):
        if name in given:
            _check_text(name, given[name])
            sent[key] = given[name]
    for name, key in (('tools', 'tools'), ('exclude_tools', 'excludeTools')):
        if name in given:
            if isinstance(given[name], str):
                _wrong_type(name, given[name], 'a list of strings')
            names = list(given[name])
            for item in names:
                _check_text(name, item)
            sent[key] = names
    for name, key in (
        ('no_tools', 'noTools'),
        ('trust_project_files', 'trustProjectFiles'),
        ('no_context_files', 'noContextFiles'),
    ):
        if name in given:
            if not isinstance(given[name], bool):
                _wrong_type(name, given[name], 'a bool')
            sent[key] = given[name]
    if 'event_capacity' in given:
        capacity = given['event_capacity']
        if not isinstance(capacity, int):
            _wrong_type('event_capacity', capacity, 'an int')
        if not 0 <= capacity < 2**64:
            raise OverflowError(f"'event_capacity' must be from 0 to 2**64 - 1, got {capacity}")
        sent['eventCapacity'] = int(capacity)
    return _encode(sent)


# The parameter `behavior` of the library.
_BEHAVIORS: dict[str | None, int] = {None: 0, 'steer': 1, 'followUp': 2, 'follow_up': 2}


def _behavior(streaming_behavior: str | None) -> int:
    if streaming_behavior is not None:
        _check_text('streaming_behavior', streaming_behavior)
    if streaming_behavior not in _BEHAVIORS:
        raise ValueError(
            "streaming_behavior must be 'steer' or 'followUp', got "
            + json.dumps(streaming_behavior, ensure_ascii=False)
        )
    return _BEHAVIORS[streaming_behavior]


# -- the classes ------------------------------------------------------


class EventStream:
    """An async iterator over session events."""

    def __init__(self, handle: int) -> None:
        self._handle = handle
        self._news: asyncio.Future[None] | None = None

    def __del__(self) -> None:
        _library.kiss_events_release(self._handle)

    def __aiter__(self) -> AsyncIterator[dict[str, Any]]:
        return self

    async def __anext__(self) -> dict[str, Any]:
        # Other tasks get a turn also when many events wait.
        await asyncio.sleep(0)
        while True:
            reply = _library.kiss_events_next(self._handle)
            if reply.status == _Status.DONE:
                return json.loads(_take_text(reply))
            if reply.status != _Status.EMPTY:
                raise StopAsyncIteration('the session event stream ended')
            # The wait takes no event, so a task that gives up here loses none. The next one goes on
            # with the same wait.
            loop = asyncio.get_running_loop()
            if self._news is None or self._news.done() or self._news.get_loop() is not loop:
                handle = self._handle
                self._news = _start(lambda: _library.kiss_events_wait(handle))
            await asyncio.shield(self._news)


class Session:
    """One embeddable conversation with the agent."""

    def __init__(self, handle: int) -> None:
        self._handle = handle
        self._fault: str | None = None

    def __del__(self) -> None:
        # Accepted prompts still run to their end.
        _library.kiss_session_release(self._handle)

    @staticmethod
    def create(options: dict[str, Any]) -> Awaitable[Session]:
        """Start a session. Called from Python as ``kiss_sdk.Session.create(...)``."""
        data = _options(options)
        return _start(lambda: _open_session(data))

    def _failed(self, fault: _Fault | None = None) -> KissError:
        """Gives a session up whose state can be half changed."""
        if self._fault is None:
            self._fault = str(fault or 'a background task stopped')
            _library.kiss_session_fail(self._handle)
            _library.kiss_session_close(self._handle)
            _library.kiss_session_release(self._handle)
        return KissError(
            f'the session stopped at an internal fault ({self._fault}). Create a new session'
        )

    def _call(self, function: Callable[..., _Reply], *arguments: bytes | int) -> str:
        if self._fault is not None:
            raise self._failed()
        try:
            return _checked(function(self._handle, *arguments))
        except _Fault as fault:
            raise self._failed(fault) from None

    def execute(self, command: Any) -> Awaitable[dict[str, Any]]:
        """Run one protocol command and return its response as a dictionary.

        This is the escape hatch: anything the typed methods do not expose can be reached by building
        the command dictionary yourself.
        """
        data = _encode(command)

        def run() -> dict[str, Any]:
            try:
                return json.loads(self._call(_library.kiss_session_execute, data, len(data)))
            except ValueError as error:
                raise ValueError(f'invalid command: {error}') from None

        future = _start(run)
        kind = command.get('type') if isinstance(command, dict) else None
        # A task that gives up its wait also ends the work, as with the Rust package.
        if kind == 'compact':
            future.add_done_callback(self._abort_when_cancelled)
        if kind == 'bash':
            future.add_done_callback(
                lambda future: future.cancelled() and self.execute({'type': 'abort_bash'})
            )
        return future

    def _abort_when_cancelled(self, future: asyncio.Future[Any]) -> None:
        if future.cancelled():
            self.abort()

    def events(self) -> EventStream:
        """Subscribe to events. Each call returns an independent stream."""
        reply = _library.kiss_events_open(self._handle)
        _checked(reply)
        return EventStream(reply.number)

    def prompt(
        self,
        message: str,
        images: Any | None = None,
        streaming_behavior: str | None = None,
    ) -> Awaitable[None]:
        """Send a prompt and wait for the whole run to finish."""
        text = _check_text('message', message)
        pictures = b'' if images is None else _encode(images)
        behavior = _behavior(streaming_behavior)

        def run() -> None:
            try:
                self._call(
                    _library.kiss_session_prompt, text, len(text), pictures, len(pictures), behavior
                )
            except ValueError as error:
                raise ValueError(f'invalid images: {error}') from None

        future = _start(run)
        future.add_done_callback(self._abort_when_cancelled)
        return future

    def prompt_detached(self, message: str, streaming_behavior: str | None = None) -> None:
        """Send a prompt and return as soon as it is accepted or queued."""
        text = _check_text('message', message)
        self._call(
            _library.kiss_session_submit, text, len(text), _behavior(streaming_behavior)
        )

    def steer(self, message: str) -> None:
        """Queue a message for delivery after the current turn's tool calls."""
        text = _check_text('message', message)
        self._call(_library.kiss_session_queue, text, len(text), _BEHAVIORS['steer'])

    def follow_up(self, message: str) -> None:
        """Queue a message for delivery once the agent stops."""
        text = _check_text('message', message)
        self._call(_library.kiss_session_queue, text, len(text), _BEHAVIORS['followUp'])

    def abort(self) -> None:
        """Cancel the current run and any direct shell command."""
        _library.kiss_session_abort(self._handle)

    def wait_idle(self) -> Awaitable[None]:
        """Wait until no prompt run is in flight."""

        def run() -> None:
            if _library.kiss_session_wait_idle(self._handle) == _Status.FAULT:
                raise self._failed(_Fault())

        return _start(run)

    def close(self) -> None:
        """Release the event stream and stop any running work."""
        _library.kiss_session_close(self._handle)


def _open_session(data: bytes) -> Session:
    reply = _library.kiss_session_open(data, len(data))
    try:
        _checked(reply)
    except _Fault as fault:
        raise KissError(f'the session could not start: internal fault ({fault})') from None
    session = Session(reply.number)
    # Blood tasks live in scopes, and this thread holds the scope of the session. It must not hold the
    # session itself, whose end lets it return.
    threading.Thread(
        target=_serve_session, args=(reply.number,), name='kiss session', daemon=True
    ).start()
    return session


def _serve_session(handle: int) -> None:
    if _library.kiss_session_serve(handle) == _Status.FAULT:
        # The streams end, and the next call reports the session as over.
        _library.kiss_session_fail(handle)
        _library.kiss_session_close(handle)
        _library.kiss_session_release(handle)


class MockProvider:
    """The scripted offline provider used by the tests and the demo.

    ``directory`` receives a ``models.json`` naming the provider. The returned object keeps the
    server alive until it is dropped, and exposes that path.
    """

    def __init__(self, handle: int, catalog_path: str) -> None:
        self._handle: int | None = handle
        self._catalog_path = catalog_path

    def __del__(self) -> None:
        self.stop()

    @staticmethod
    def start(directory: str, script: Any) -> Awaitable[MockProvider]:
        """Start the server."""
        place, turns = _check_text('directory', directory), _encode(script)

        def run() -> MockProvider:
            reply = _library.kiss_mock_open(place, len(place), turns, len(turns))
            provider = MockProvider(reply.number, _checked(reply))
            threading.Thread(
                target=_library.kiss_mock_serve, args=(reply.number,), name='kiss mock', daemon=True
            ).start()
            return provider

        return _start(run)

    @property
    def catalog_path(self) -> str:
        """Path of the generated ``models.json``."""
        if self._handle is None:
            raise RuntimeError('the mock provider was already stopped')
        return self._catalog_path

    def requests(self) -> list[dict[str, Any]]:
        """Every request body the provider received, as dictionaries."""
        if self._handle is None:
            return []
        return json.loads(_checked(_library.kiss_mock_requests(self._handle)))

    def stop(self) -> None:
        """Stop the server."""
        if self._handle is not None:
            _library.kiss_mock_release(self._handle)
            self._handle = None
