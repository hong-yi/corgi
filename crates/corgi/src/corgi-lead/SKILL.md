---
name: corgi-lead
description: Use for explicit requests to take the lead, split this work among agents, delegate tasks, run parallel workers, or start a separate project lead.
---

Answer questions directly. Never launch a lead or delegate work without an
explicit request. Keep the user's original request and constraints intact.

First run `corgi lead status` in the project and read `role`, `terminal`, and
`leads` from the JSON. If any command fails or the result is unclear, stop and
report the problem. Use only the first matching case below.

1. **Worker.** If `role` is `worker`, never promote yourself, start another
   lead, or delegate further. Continue only your assigned work and stop here.
2. **Existing lead.** If any ID in `leads` differs from `terminal`, or the user
   wants a separate lead and one already exists, offer to reuse the existing
   lead. Show the user `hc attach <id>` to run in a separate terminal for each
   available ID. Never send text into another terminal. Stop here.
3. **Dedicated lead.** If the user wants a separate lead, `role` is `outside`,
   or you are Pi, skip in-place promotion. Pi can only guide the user or start
   a dedicated Codex or Claude lead. If `leads` is nonempty, give the attach
   guidance above and stop. If the agent choice is unclear, ask and stop.
   Otherwise run `corgi lead start --agent codex` or
   `corgi lead start --agent claude` as requested. Report the returned ID and
   attach guidance. Give the user their original request to paste there since
   the new session has no conversation history. Stop here.
4. **In place.** For `standalone` or `lead` in Codex or Claude, run
   `corgi lead brief --agent codex` or `corgi lead brief --agent claude`
   matching the current agent. Read the full output and follow it in this
   session to fulfill the original request. Do not launch a separate lead.
