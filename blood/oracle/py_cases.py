"""Uses every part of the Python package and prints what a program sees.

Run it with the Python of each package and compare the output, which must be the same:

    ../crates/kiss-py/.venv/bin/python oracle/py_cases.py > build/py-rust.txt
    bindings/python/.venv/bin/python oracle/py_cases.py > build/py-blood.txt
    diff build/py-rust.txt build/py-blood.txt

Times, ids and temporary paths are replaced, because they differ between any two runs. The home is an
empty folder.
"""

from __future__ import annotations

import asyncio
import gc
import json
import os
import re
import sys
import tempfile
from collections.abc import Awaitable, Callable
from pathlib import Path
from typing import Any

HOME = tempfile.mkdtemp(prefix='kiss-home-')
os.environ['HOME'] = HOME

import kiss_sdk  # noqa: E402
from kiss_sdk._kiss import MockProvider  # noqa: E402
from kiss_sdk._kiss import Session as NativeSession  # noqa: E402

folder = Path(tempfile.mkdtemp(prefix='kiss-py-')).resolve()


def show(*values: Any) -> None:
    text = ' '.join(
        value if isinstance(value, str) else json.dumps(value, default=repr, ensure_ascii=False)
        for value in values
    )
    text = text.replace(str(folder), 'FOLDER').replace(HOME, 'HOME').replace(folder.name, 'FOLDER')
    text = re.sub(r'\d{4}-\d\d-\d\d-\d\d-\d\d-\d\d', 'TIME', text)
    text = re.sub(r'127\.0\.0\.1:\d+', 'ADDRESS', text)
    text = re.sub(r'"timestamp": (\d{13}|"[^"]+")', '"timestamp": 0', text)
    text = re.sub(r'[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}', 'UUID', text)
    text = re.sub(r'"(id|parentId|leafId|entryId|targetId)": "[0-9a-f]{8}"', r'"\1": "ID"', text)
    text = re.sub(r'\d{4}-\d\d-\d\dT[\d:.-]+Z?', 'TIME', text)
    print(text[:4000])


async def refused(label: str, use: Callable[[], Any]) -> None:
    """The class and the text of the exception, or the result."""
    try:
        result = use()
        if isinstance(result, Awaitable):
            result = await asyncio.wait_for(result, 20)
        show(label, 'gave', result)
    except Exception as error:
        show(label, type(error).__name__, str(error))


async def start(name: str, script: list[Any], **options: Any) -> tuple[Any, Any, Path]:
    place = folder / name
    provider = await MockProvider.start(str(place), script)
    defaults: dict[str, Any] = {
        'cwd': str(place),
        'model': 'mock/mock-1',
        'models_file': provider.catalog_path,
        'no_context_files': True,
    }
    session = await kiss_sdk.Session.create(**(defaults | options))
    return provider, session, place


async def detach(session: Any, message: str) -> None:
    """``prompt_detached`` by another way: in the Rust package 0.0.51 it panics with "there is no
    reactor running" when it starts a run, because it is not called in a task of tokio."""
    assert (await session.execute({'type': 'prompt', 'message': message}))['success']


async def until_settled(events: Any) -> list[Any]:
    seen = []
    async for event in events:
        seen.append(event.data)
        if event.type == 'agent_settled':
            return seen
    return seen


async def conversation() -> None:
    write = {'toolCall': {'name': 'write', 'arguments': {'path': 'a/b.txt', 'content': 'é\n'}}}
    both = [{'toolCall': {'id': f'c{i}', 'name': 'bash', 'arguments': {'command': f'echo {i}'}}} for i in (1,)]
    provider, session, place = await start('talk', [[write, *both], [{'text': 'Done, 🎉 "ok".'}], [{'text': 'again'}]])
    events = session.events()
    pending = asyncio.create_task(until_settled(events))
    await session.prompt('go')
    seen = await asyncio.wait_for(pending, 10)
    ends = sorted(json.dumps(e, sort_keys=True) for e in seen if e['type'].startswith('tool'))
    show('events', [e for e in seen if not e['type'].startswith('tool')])
    show('tools', [re.sub(r'\d+ms', 'MS', e) for e in ends])
    show('file', (place / 'a/b.txt').read_text())
    show('requests', provider.requests())
    show('state', repr(await session.state()))
    show('messages', await session.messages())
    show('entries', await session.entries())
    show('tree', await session.tree())
    show('stats', await session.session_stats())
    show('last', await session.last_assistant_text())
    show('fork', await session.fork_messages())
    await detach(session, 'more')
    show('settled', [e['type'] for e in await asyncio.wait_for(until_settled(events), 10)])
    await session.set_session_name('a name')
    await session.set_steering_mode(kiss_sdk.QueueMode.ALL)
    await session.set_follow_up_mode(kiss_sdk.QueueMode.ALL)
    await session.set_auto_retry(False)
    await session.set_auto_compaction(False)
    show('state', repr(await session.state()))
    show('levels', await session.available_thinking_levels(), await session.tools(), await session.clear_queue())
    show('models', len(await session.available_models()), await session.available_models('mock'))
    show('bash', repr(await session.bash('echo out; sleep 0.1; echo err >&2; exit 3')))
    await session.abort_bash()
    await session.new_session()
    show('fresh', await session.messages(), await session.last_assistant_text())
    session.close()
    session.close()
    show('ended', [e['type'] for e in await asyncio.wait_for(until_settled(events), 10)])
    await refused('next', lambda: events._native.__anext__())
    await refused('prompt', lambda: session.prompt('x'))
    await refused('detached', lambda: session.prompt_detached('x'))
    await refused('steer', lambda: session.steer('x'))
    await refused('bash', lambda: session.bash('ls'))
    await refused('ping', session.ping)
    await refused('abort', session.abort)
    await refused('idle', session.wait_idle)
    provider.stop()
    provider.stop()
    await refused('path', lambda: provider.catalog_path)
    show('requests', provider.requests())


async def wrong_values() -> None:
    provider, session, place = await start('wrong', [[{'text': 'x'}]])
    native = session._native
    for command in (
        {},
        [],
        'text',
        None,
        5,
        1.5,
        {'type': 5},
        {'type': 'teleport'},
        {'type': 'prompt'},
        {'type': 'prompt', 'message': 5},
        {'type': 'prompt', 'message': 'x', 'images': 'y'},
        {'type': 'prompt', 'message': 'x', 'streamingBehavior': 'never'},
        {'type': 'set_auto_retry', 'enabled': 1},
        {'type': 'set_steering_mode', 'mode': 'some'},
        {1: 2},
        {'type': 'ping', 'x': float('nan')},
        {'type': 'ping', 'x': object()},
        {'type': 'ping', 'x': 2**70},
        {'type': 'ping', 'x': (1, {2}, 2**63)},
        {'type': 'set_model', 'provider': 'no', 'modelId': 'such'},
        {'type': 'set_thinking_level', 'level': 'wild'},
        {'type': 'set_thinking_level', 'level': 'high'},
        {'type': 'get_entries', 'since': 'nothing'},
        {'type': 'switch_session', 'sessionPath': str(place / 'none.jsonl')},
        {'type': 'fork', 'entryId': 'none'},
        {'type': 'compact'},
        {'type': 'steer', 'message': ' '},
        {'type': 'follow_up', 'message': ''},
        {'type': 'prompt', 'message': ''},
    ):
        await refused(f'execute {command!r}'[:60].split(' at 0x')[0], lambda command=command: native.execute(command))
    await refused('images', lambda: session.prompt('x', images=[{'data': 5}]))
    await refused('images', lambda: session.prompt('x', images=[{'data': 'AA'}]))
    await refused('behavior', lambda: session.prompt('x', streaming_behavior='late'))
    await refused('behavior', lambda: session.prompt_detached('x', streaming_behavior='late'))
    await refused('empty', lambda: session.prompt(' '))
    await refused('empty', lambda: session.prompt_detached(''))
    await refused('empty', lambda: session.steer(''))
    await refused('empty', lambda: session.follow_up(''))
    session.close()
    options: dict[str, Any] = {'cwd': str(place), 'model': 'mock/mock-1', 'models_file': provider.catalog_path}
    for more in (
        {'model': 'mock/none'},
        {'thinking_level': 'wild'},
        {'session': 'elsewhere'},
        {'session': 'open:' + str(place / 'none.jsonl')},
        {'models_file': str(place / 'none.json')},
    ):
        await refused(f'create {sorted(more)}', lambda more=more: NativeSession.create(options | more))
    for more in ({'model': 5}, {'tools': 5}, {'tools': [5]}, {'no_tools': 'yes'}, {'event_capacity': 'x'}, {'event_capacity': -1}):
        try:
            await NativeSession.create(options | more)
            show('create', sorted(more), 'gave a session')
        except Exception as error:
            show('create', sorted(more), type(error).__name__)
    for script in (5, [5], [[{}]], [[{'toolCall': {}}]]):
        await refused(f'mock {script}', lambda script=script: MockProvider.start(str(place), script))


async def saved_sessions() -> None:
    provider, session, place = await start('saved', [[{'text': 'one'}], [{'text': 'two'}]], session='create', session_dir=str(folder / 'sessions'), session_name='named', system_prompt='sys', append_system_prompt='more', tools=['read'], exclude_tools=['bash'])
    await session.prompt('first')
    state = await session.state()
    assert state.session_file is not None
    show('state', repr(state), provider.requests()[0]['messages'][0])
    session.close()
    again = await kiss_sdk.Session.create(cwd=str(place), model='mock/mock-1', models_file=provider.catalog_path, session='open:' + state.session_file, no_tools=True)
    show('opened', [m['role'] for m in await again.messages()], await again.tools())
    copy = await kiss_sdk.Session.create(cwd=str(place), model='mock/mock-1', models_file=provider.catalog_path, session='fork:' + state.session_file, session_dir=str(folder / 'sessions'))
    entry = (await copy.fork_messages())[0]
    show('forked', await copy.fork(entry['entryId']), len(await copy.messages()))
    await refused('export', lambda: copy.execute({'type': 'export_html', 'outputPath': str(place / 'page.html')}))
    show('page', (place / 'page.html').exists())


async def busy() -> None:
    slow = {'toolCall': {'name': 'bash', 'arguments': {'command': 'sleep 0.3; echo slept'}}}
    provider, session, place = await start('busy', [[slow], [{'text': 'x'}]])
    events = session.events()
    await detach(session, 'go')
    async for event in events:
        if event.type == 'tool_execution_start':
            break
    await refused('busy', lambda: session.prompt('x'))
    await refused('busy', lambda: session.prompt_detached('x'))
    show('streaming', (await session.state()).is_streaming)
    session.steer('steered')
    session.follow_up('followed')
    await session.prompt('by the prompt', streaming_behavior='followUp')
    await asyncio.wait_for(session.wait_idle(), 10)
    show('roles', [m['role'] if m['role'] != 'user' else m['content'] for m in await session.messages()])
    # An abort ends the run.
    provider, session, place = await start('abort', [[{'toolCall': {'name': 'bash', 'arguments': {'command': 'sleep 20'}}}], [{'text': 'x'}]])
    events = session.events()
    pending = asyncio.ensure_future(session.prompt('go'))
    async for event in events:
        if event.type == 'tool_execution_start':
            break
    session.abort()
    await asyncio.wait_for(pending, 5)
    show('aborted', [m['role'] for m in await session.messages()], (await session.state()).is_streaming)


async def lifetimes() -> None:
    provider, session, place = await start('life', [[{'text': 'x' * 40}]], event_capacity=2)
    lagging = session.events()
    await session.prompt('go')
    first = await lagging.__anext__()
    show('lag', first.type)
    # Giving up a wait loses no event.
    quiet = session.events()
    for _ in range(3):
        try:
            await asyncio.wait_for(quiet.__anext__(), 0.02)
        except TimeoutError:
            show('nothing yet')
    await session.set_session_name('n')
    await detach(session, 'more')
    show('after the wait', (await asyncio.wait_for(quiet.__anext__(), 5)).type in ('agent_start', 'event_lag'))
    await session.wait_idle()
    # A session without a name still finishes its prompt.
    provider, session, place = await start('drop', [[{'text': 'end'}]])
    events = session.events()
    await detach(session, 'go')
    del session
    gc.collect()
    show('dropped', [e['type'] for e in await asyncio.wait_for(until_settled(events), 10)][-2:])
    await refused('over', lambda: events._native.__anext__())
    many = await asyncio.gather(*(start(f'many{i}', [[{'text': str(i)}]]) for i in range(8)))
    await asyncio.gather(*(session.prompt('go') for _, session, _ in many))
    show('many', [await session.last_assistant_text() for _, session, _ in many])


async def main() -> None:
    for part in (conversation, wrong_values, saved_sessions, busy, lifetimes):
        if len(sys.argv) > 1 and part.__name__ not in sys.argv[1:]:
            continue
        print(f'== {part.__name__}')
        await part()


asyncio.run(main())
