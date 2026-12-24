"""What the border to the library must do: never wait on the event loop, and never crash the process."""

from __future__ import annotations

import asyncio
import gc
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any

import kiss_sdk
import pytest
from kiss_sdk import _kiss
from kiss_sdk._kiss import MockProvider


async def start(folder: Path, script: list[Any]) -> tuple[MockProvider, kiss_sdk.Session]:
    provider = await MockProvider.start(str(folder), script)
    session = await kiss_sdk.Session.create(
        cwd=str(folder), model='mock/mock-1', models_file=provider.catalog_path, no_context_files=True
    )
    return provider, session


def bash(command: str) -> dict[str, Any]:
    return {'toolCall': {'name': 'bash', 'arguments': {'command': command}}}


async def test_a_detached_prompt_runs_in_the_background(tmp_path: Path) -> None:
    _provider, session = await start(tmp_path, [[{'text': 'hello'}]])
    events = session.events()
    session.prompt_detached('go')
    async with asyncio.timeout(5):
        kinds = []
        async for event in events:
            kinds.append(event.type)
            if event.type == 'agent_settled':
                break
    assert kinds[0] == 'agent_start'
    assert await session.last_assistant_text() == 'hello'


async def test_the_event_loop_turns_while_the_library_works(tmp_path: Path) -> None:
    _provider, session = await start(tmp_path, [[bash('sleep 0.4')], [{'text': 'x'}]])
    gaps = [0.0]

    async def tick() -> None:
        last = time.perf_counter()
        while True:
            await asyncio.sleep(0.005)
            now = time.perf_counter()
            gaps.append(now - last)
            last = now

    ticker = asyncio.create_task(tick())
    await asyncio.gather(session.prompt('go'), session.wait_idle(), *(session.state() for _ in range(20)))
    ticker.cancel()
    assert len(gaps) > 20
    assert max(gaps) < 0.2


async def test_a_closed_session_gives_errors(tmp_path: Path) -> None:
    provider, session = await start(tmp_path, [[{'text': 'x'}]])
    events = session.events()
    session.close()
    session.close()
    with pytest.raises(kiss_sdk.KissError, match='closed'):
        await session.prompt('x')
    with pytest.raises(kiss_sdk.KissError, match='closed'):
        session.steer('x')
    assert [event async for event in events] == []
    assert await session.ping()
    provider.stop()
    provider.stop()


async def test_an_old_handle_is_refused(tmp_path: Path) -> None:
    _provider, session = await start(tmp_path, [[{'text': 'x'}]])
    native = session._native
    library = _kiss._library
    library.kiss_session_release(native._handle)
    library.kiss_session_release(native._handle)
    with pytest.raises(kiss_sdk.KissError, match='is over'):
        await session.ping()
    for wrong in (0, 1, 2**64 - 1, native._handle + 1):
        assert library.kiss_session_execute(wrong, b'{"type":"ping"}', 15).status == 6
        assert library.kiss_events_next(wrong).status == 6
        assert library.kiss_session_wait_idle(wrong) == 6
        library.kiss_session_close(wrong)
        library.kiss_events_release(wrong)
        library.kiss_mock_release(wrong)


async def test_a_fault_of_the_library_is_an_error_and_ends_only_its_session(tmp_path: Path) -> None:
    _provider, session = await start(tmp_path, [[{'text': 'x'}]])
    _other, healthy = await start(tmp_path / 'other', [[{'text': 'fine'}]])
    events = session.events()
    # The library refuses a text without an address with a trap.
    with pytest.raises(kiss_sdk.KissError, match='internal fault'):
        session._native._call(_kiss._library.kiss_session_execute, None, 5)  # type: ignore[arg-type]
    with pytest.raises(kiss_sdk.KissError, match='internal fault'):
        await session.ping()
    async with asyncio.timeout(5):
        assert [event async for event in events] == []
    await healthy.prompt('go')
    assert await healthy.last_assistant_text() == 'fine'


async def test_a_cancelled_prompt_ends_its_work(tmp_path: Path) -> None:
    _provider, session = await start(tmp_path, [[bash('sleep 30')], [{'text': 'next'}]])
    with pytest.raises(TimeoutError):
        await asyncio.wait_for(session.prompt('go'), 0.3)
    await asyncio.wait_for(session.wait_idle(), 5)
    await session.prompt('again')
    assert await session.last_assistant_text() == 'next'
    with pytest.raises(TimeoutError):
        await asyncio.wait_for(session.bash('sleep 30'), 0.2)
    await asyncio.wait_for(session.bash('true'), 5)


async def test_a_cancelled_wait_loses_no_event(tmp_path: Path) -> None:
    _provider, session = await start(tmp_path, [[{'text': 'x'}]])
    events = session.events()
    for _ in range(20):
        with pytest.raises(TimeoutError):
            await asyncio.wait_for(anext(events), 0.001)
    await session.prompt('go')
    first = await asyncio.wait_for(anext(events), 5)
    assert first.type == 'agent_start'


async def test_objects_that_nobody_holds_go_away(tmp_path: Path) -> None:
    before = set(threading.enumerate())
    provider, session = await start(tmp_path, [[{'text': 'x'}]])
    streams = [session.events() for _ in range(10)]
    # The threads of the session and of the provider. Those of earlier tests can still be ending.
    own = [
        thread
        for thread in threading.enumerate()
        if thread not in before and thread.name.startswith('kiss ')
    ]
    assert len(own) == 2
    del provider, session, streams
    gc.collect()
    async with asyncio.timeout(5):
        while any(thread.is_alive() for thread in own):
            await asyncio.sleep(0.01)


def test_several_event_loops_and_threads(tmp_path: Path) -> None:
    answers: list[str | None] = []

    async def talk(number: int) -> None:
        _provider, session = await start(tmp_path / str(number), [[{'text': str(number)}]])
        await session.prompt('go')
        answers.append(await session.last_assistant_text())

    workers = [threading.Thread(target=lambda n=n: asyncio.run(talk(n))) for n in range(6)]
    for worker in workers:
        worker.start()
    for worker in workers:
        worker.join(20)
    assert sorted(answer or '' for answer in answers) == ['0', '1', '2', '3', '4', '5']


def test_a_process_ends_while_the_library_works(tmp_path: Path) -> None:
    program = f"""
import asyncio, kiss_sdk
from kiss_sdk._kiss import MockProvider

async def main():
    provider = await MockProvider.start({str(tmp_path)!r}, [[{bash('sleep 30')!r}]])
    session = await kiss_sdk.Session.create(cwd={str(tmp_path)!r}, model='mock/mock-1', models_file=provider.catalog_path)
    events = session.events()
    session.prompt_detached('go')
    async for event in events:
        if event.type == 'tool_execution_start':
            break
    asyncio.ensure_future(session.wait_idle())
    await asyncio.sleep(0.05)
    print('leaving')

asyncio.run(main())
"""
    done = subprocess.run([sys.executable, '-c', program], capture_output=True, text=True, timeout=15)
    assert (done.returncode, done.stdout, done.stderr) == (0, 'leaving\n', '')
