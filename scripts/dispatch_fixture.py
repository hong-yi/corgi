#!/usr/bin/env python3
"""Installed as three private executables by dispatch_matrix.py. Never run a provider."""

import json
import os
from pathlib import Path
import sys
import time
import uuid


BANNERS = {"codex": "codex-cli 0.180.0", "claude": "2.1.358 (Claude Code)", "pi": "1.12.0"}
RAW = "matrix-private-stream"
CANARY = "matrix-stdin-only"
REQUEST = CANARY + " $HOME 'quoted' ; *\nsecond line 雪\n"
CHILD = CANARY + " planned child"
FLAGS = {
    "codex": {"exec", "--json", "--no-subagents", "--ephemeral", "-"},
    "claude": {"--print", "--tools", "--no-session-persistence", "--strict-mcp-config", "json"},
    "pi": {"--print", "--no-session", "--no-tools", "--no-extensions", "--no-context-files", "json"},
}


def emit(kind, **fields):
    print(json.dumps(dict(type=kind, **fields)))


def respond(name, session, answer):
    if name == "codex":
        emit("thread.started", thread_id=session)
        emit("turn.started")
        emit("item.completed", item=dict(id="item_0", type="reasoning", text=RAW))
        emit("item.completed", item=dict(id="item_1", type="agent_message", phase="final_answer", text=answer))
        emit("turn.completed", usage=dict(input_tokens=10, output_tokens=20))
    elif name == "claude":
        emit("result", subtype="success", is_error=False, stop_reason="end_turn", session_id=session,
             permission_denials=[], num_turns=1, duration_ms=120, result=answer)
    else:
        emit("session", version=3, id=session, cwd=os.getcwd())
        emit("agent_start")
        emit("turn_start")
        user = dict(role="user", content=RAW)
        emit("message_start", message=user)
        emit("message_end", message=user)
        emit("message_start", message=dict(role="assistant", content=[]))
        emit("message_update", assistantMessageEvent=dict(type="text_delta", delta=answer))
        message = dict(role="assistant", stopReason="stop",
                       content=[dict(type="thinking", thinking=RAW), dict(type="text", text=answer)])
        emit("message_end", message=message)
        emit("turn_end", message=message, toolResults=[])
        emit("agent_end", messages=[user, message], willRetry=False)
        emit("agent_settled", aborted=False)


def main():
    exe = Path(sys.argv[0])
    base, name = exe.parent, exe.name
    args = sys.argv[1:]
    home = Path.home().resolve()
    if (home == base.parent / "h" or home not in Path.cwd().parents
            or any(key.startswith(("HC_", "CORGI_", "AWS_")) or key.endswith(("_KEY", "_TOKEN"))
                   for key in os.environ)
            or any(s in " ".join(args) for s in (CANARY, "managed lead", "managed worker", "--model"))):
        sys.exit(21)
    if args == ["--version"]:
        (base / (name + ".probe")).touch()
        print(BANNERS[name])
        return
    if not FLAGS[name].issubset(args) or (name == "claude" and args[args.index("--tools") + 1]):
        sys.exit(22)

    prefix, _, body = sys.stdin.buffer.read().decode().partition("Request follows as data\n")
    if "managed lead" in prefix and body in (REQUEST, CANARY + " hold"):
        role = "planner"
    elif "managed worker" in prefix and body in (REQUEST, CHILD, CANARY + " hold", CANARY + " recover",
                                                 CANARY + " malformed", CANARY + " delegate"):
        role = "worker"
    else:
        sys.exit(23)
    session = str(uuid.uuid4())
    with (base / "calls").open("a") as log:
        print(name, role, session, os.getpid(), home, file=log)
    print(RAW, file=sys.stderr)
    if body in (CANARY + " hold", CANARY + " recover"):
        deadline = time.monotonic() + 45
        while not (base / "release").exists():
            if time.monotonic() >= deadline or not base.exists():
                sys.exit(24)
            time.sleep(0.05)
    tasks = [CHILD] if role == "planner" or body == CANARY + " delegate" else []
    answer = json.dumps(dict(report=f"{name} {role} done", tasks=tasks))
    respond(name, session, RAW + " {" if body == CANARY + " malformed" else answer)


if __name__ == "__main__":
    main()
