"""The cost of the border to the library, in microseconds. Run it with the Python of each package."""

from __future__ import annotations

import asyncio
import os
import resource
import statistics
import sys
import tempfile
import time
from collections.abc import Awaitable, Callable

os.environ['HOME'] = tempfile.mkdtemp(prefix='kiss-home-')
started = time.perf_counter()
import kiss_sdk  # noqa: E402
from kiss_sdk._kiss import MockProvider  # noqa: E402

imported = time.perf_counter() - started


async def measure(name: str, rounds: int, use: Callable[[], Awaitable[object]]) -> None:
    times = []
    for _ in range(rounds):
        before = time.perf_counter()
        await use()
        times.append((time.perf_counter() - before) * 1e6)
    print(f'{name:32} median {statistics.median(times):9.1f}  p95 {sorted(times)[int(rounds * 0.95)]:9.1f}')


async def main() -> None:
    print(f'{"import":32} once   {imported * 1e6:9.1f}')
    folder = tempfile.mkdtemp(prefix='kiss-bench-')
    # Each prompt gives 4 pieces of text and 13 events.
    provider = await MockProvider.start(folder, [[{'text': 'x' * 400}]])

    async def create() -> kiss_sdk.Session:
        return await kiss_sdk.Session.create(
            cwd=folder, model='mock/mock-1', models_file=provider.catalog_path, no_context_files=True
        )

    await measure('create', 30, create)
    session = await create()
    await session.ping()
    await measure('ping', 5000, session.ping)
    await measure('state', 3000, session.state)
    await measure('32 pings at once', 300, lambda: asyncio.gather(*(session.ping() for _ in range(32))))
    await measure('all models', 30, session.available_models)

    async def bash_events() -> None:
        # The events of one command cross the border one by one.
        events = session.events()
        await session.bash('true')

    await measure('bash true', 50, bash_events)
    events = session.events()

    async def prompt() -> None:
        pending = asyncio.ensure_future(session.prompt('go'))
        async for event in events:
            if event.type == 'agent_settled':
                break
        await pending

    await measure('prompt with its events', 200, prompt)
    usage = resource.getrusage(resource.RUSAGE_SELF)
    memory = usage.ru_maxrss / (1 if sys.platform == 'darwin' else 1 / 1024) / 1e6
    print(f'{"peak memory in MB":32} {memory:16.1f}')


asyncio.run(main())
