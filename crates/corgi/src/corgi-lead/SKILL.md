---
name: corgi-lead
description: Use for explicit requests to take the lead, split this work among agents, delegate tasks, run parallel workers, or start a separate project lead.
---

Answer informational questions directly, including questions about delegation.
Do not run commands or take other actions for them. Never start a lead just
to get guidance. If this session already follows a lead brief, continue to
follow it for subsequent requests and skip routing.

Only begin routing on an explicit request to lead or delegate. Preserve the
user's request and constraints. Run `corgi lead status` in the project and read
`role`, `terminal`, and `leads` from the JSON. Linked Git worktrees share lead
discovery. If a command fails or the result is unclear, stop and report the
problem. Use the first matching case.

1. **Worker.** A viewed worker is still a worker. If `role` is `worker`, never
   promote yourself, start another lead, or delegate further. Continue only
   your assigned work and stop here.
2. **Existing lead.** If any ID in `leads` differs from `terminal`, or the user
   wants a separate lead and one already exists, offer to reuse the existing
   lead. Show an attach command for each available ID. IDs are local to
   one core. On the default core use `corgi attach t9` with the actual ID.
   For other cores keep the same `--session NAME` or `--socket PATH` before
   `attach`. Tell the user to run it in a separate shell outside corgi.
   Never send text into another terminal. Stop here.
3. **Dedicated lead.** If the user wants a separate lead, `role` is `outside`,
   or you are Pi, skip in-place promotion. Pi can only guide the user or start
   a dedicated Codex or Claude lead. If `leads` is nonempty, give the attach
   guidance above and stop. Start only if the user explicitly requests a separate
   lead and specifies the agent. Otherwise ask and stop.
   Run `corgi lead start --agent codex` or
   `corgi lead start --agent claude` as requested. Report the ID and exact attach
   command returned by `corgi lead start`. Tell the user to run it in a separate
   shell outside corgi. Give them their original request to paste there since
   the new session has no conversation history. Stop here.
4. **In place.** For `standalone` or `lead` in Codex or Claude, run
   `corgi lead brief --agent codex` or `corgi lead brief --agent claude`
   matching the current agent. Read the full output and follow it in this
   session for the original and subsequent requests. Do not start a
   separate lead.
