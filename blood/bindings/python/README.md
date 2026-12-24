# kiss-agent-sdk for Python

Python 3.11+ bindings for the KISS coding agent. One wheel for each system
serves every version of Python, also without the interpreter lock, because the
package calls its library with `ctypes`.

```python
import asyncio
from kiss_sdk import Session


async def main() -> None:
    async with await Session.create(tools=['read', 'bash']) as session:
        events = session.events()
        session.prompt_detached('List the files here')
        async for event in events:
            if event.type == 'message_update':
                update = event['assistantMessageEvent']
                if update['type'] == 'text_delta':
                    print(update['delta'], end='', flush=True)
            if event.type == 'agent_settled':
                break


asyncio.run(main())
```

Build locally with:

```sh
cd blood/bindings/python
uv venv --python 3.12 .venv
uv pip install --python .venv '.[test]'
.venv/bin/pytest -q
```

`BLOOD` names the compiler when it is neither in `PATH` nor in `~/.blood/bin`.

A function of the library that waits runs on a daemon thread, so the event loop
never waits. An internal fault of the library raises `KissError` and ends its
session, and the process and its other sessions go on. Running out of stack or
memory still ends the process.

See the repository's `docs/sdk.md` and `docs/rpc.md` for the complete API and
event protocol.
