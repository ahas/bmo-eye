# Working in bmo-eye

This repository holds the vision unit: its server, its CLI noun `eye` with the sub-verbs `watch`, `see` and
`read`, the tool the tool host places for the agents, and the documents that state how the three modes and
their chains are run.

Archive documents and reports for the owner are written in Korean; the documents under `docs/` stay in English.

## Rules

- **A document is optional.** Where one is written, it states concise structural facts and goals only, as
  "feature A works through B"; an existing one that says far more may be cut down to that.
- `docs/openapi.json` is generated from the types the routes take and answer, and the suite holds the kept
  document to them: a change to a route or a body writes it again with
  `cargo run -p eye-server --example openapi > docs/openapi.json`.
- No `bmo-*` dependency but the base libraries `bmo-app-attach`, `bmo-app-transport`, `bmo-app-testing` (the tests
  alone) and `bmo-chain`, the account service's client. Another unit is reached over HTTP on the road the transport gives it: the unit's socket where one
  answers beside its port on this machine, its address everywhere else. The model gateway and the jake hub keep
  the addresses the settings give them. The testbed's `dependencies` check fails on
  any other `bmo-*` dependency.
- The server is written in Rust and holds no model, no weight and no card. Pictures are read by the agent agency
  keeps for reading them (`docs/engines.md`); nothing of this unit is installed as a model anywhere.
- A look asks the model gateway (the settings' `[gateway]` section) for `agent:picture-reader` in OpenAI's chat
  completions; a picture is an `image_url` part. The unit names no model and sends no thinking setting. Where the
  agent does not answer, the look falls to the caller.
- The speech node is reached through the jake hub's control API (`POST <hub>/exec?agent=<speech.agent>`, bearer token
  in `~/.local/share/jake/hub.env`, SSE output) for a video's speech; there is no direct ssh. The speech paths
  are the node account's own, under its home.
- The vision unit takes no card from bmo-arbiter and no other service is stopped by hand.
- Every measurement carries the node, the engine version, the model file and the commit it was taken at.
