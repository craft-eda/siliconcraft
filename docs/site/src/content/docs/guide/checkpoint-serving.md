---
title: Serve a checkpoint
description: Read-only local sessions and SSH protocol relay.
---

On Unix, serve a checkpoint in an existing directory that you own:

```sh
mkdir -m 700 view-run
sc serve design.sckpt --run view-run
```

The command creates `session.json`, `session.sock` and `session.lock`. Discovery and socket permissions are 0600. The directory cannot be writable by another user. Checkpoint loading supports the application's registered extensions and reports corrupt or unknown sections with their checkpoint diagnostic codes. Queries show the checkpoint's real objects and geometry. Mutation requests return a read-only error.

The command reports selected policy values on stderr. To override the polling interval or cancellation slots:

```sh
sc serve design.sckpt --run view-run --poll-ms 20 --cancel-requests 2
```

Use `--limits limits.json` for a JSON object of protocol limit overrides, such as `{"connections":4,"query_workers":2}`. Omitted limits are reported with their selected values. Unknown fields, zero values and inconsistent budgets fail. The limit file is capped at 64 KiB.

SIGINT, SIGTERM or SIGHUP stops the service, joins its threads and removes its discovery and socket files. The lock file remains to preserve lock identity across restarts. An interrupted process can leave stale discovery or a stale socket; the next server safely replaces stale state under its lock. A live socket or another lock owner gives a conflict. Readers never remove stale files or infer liveness from a PID.

`sc rpc-proxy -- view-run` relays framed protocol bytes on stdin and stdout. The `--` ends option parsing, including when a run path starts with `-`. It checks the discovered session using the client's own first hello without consuming a request ID. Diagnostics go to stderr. A protocol client must send a valid first hello and keep input open while waiting for its replies.

Remote clients use `ssh <host> sc rpc-proxy -- <run>` through `sc-view::transport::RemoteTransport::ssh()`. The library quotes the remote command and path for the remote shell. Spaces, quotes and shell metacharacters stay literal path data. A custom executable-and-argv template uses exactly one whole `{run}` argument and optionally one whole `{host}` argument. No local shell expands that template. See [view transport](/design/tools-and-ui/view-transport/) for ownership and process-lifetime details.
