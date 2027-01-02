---
title: Offload configuration and job contract
description: The host configuration and the engine manifest that the offload commands read, and the files of a job that the runner and an engine exchange.
---

## Read and written

The `offload.*` commands read the host configuration and the engine manifests, both TOML files outside the repository. They write the request of a job and read its status and result, JSON files in the job directory on the host, under contract `sc.offload.request` version 1. The formats are our own. The configuration is read by `sc_cmd_offload::config` into the types of `craft_worker::offload::config`; the job files are `craft_worker::offload::job`. The [worker processes](/design/platform/worker-processes/#offload-to-another-host) design page explains the runtime, and the [threads](/guide/working/threads/#remote-jobs) guide page shows how to run a job.

## Host configuration

The file is the `config` parameter of the command, else the file named by `SC_OFFLOAD_CONFIG`, else `siliconcraft/offload.toml` under `XDG_CONFIG_HOME`, else under `$HOME/.config`. No such file is `WRK0229`. A file larger than 1 MiB, an unknown key, a missing required key or a value of the wrong type is `WRK0201`, which names the file and the key.

The file has one table `[host.<alias>]` per host. An alias uses only `A-Z a-z 0-9 . _ -`.

| Key | Type | Required | Meaning |
|---|---|---|---|
| `root` | absolute path | yes | The root on the host: it holds the store `cas/` and the jobs `jobs/`. |
| `ssh` | `user@host` | no | The ssh transport to that target. Absent: the host is this machine (the local transport). It may not start with `-` or hold white space. |
| `identity` | path | no, with `ssh` | The private key, given to ssh as `-i` with `IdentitiesOnly=yes`. Absolute, or starting with `~/` (the home directory); a relative path is `WRK0201`. |
| `ssh_options` | list of strings | no, with `ssh` | More arguments of every ssh call, before ours, so an option given here wins (ssh takes the first value of an option). |
| `connect_timeout_s` | integer, 1 or more | no, with `ssh` | The ssh connect timeout. Absent: 10 (note `WRK0228`). |
| `command_timeout_s` | integer, 1 or more | no | The time limit of a transport command that moves no file. Absent: 300 (note `WRK0228`). Past it the command is stopped (`WRK0230`). |
| `copy_timeout_s` | integer, 1 or more | no | The time limit of one copy of a file. Absent: 86400 (note `WRK0228`). |
| `start_timeout_s` | integer, 1 or more | no | How long a job folder whose engine has not written its pid file yet reads as starting (queued). Past it, such a folder reads as died. Absent: 120 (note `WRK0228`); the start script waits up to 30 s for the pid. |
| `engines.<name>` | path | no | The engine manifest of engine `<name>`, relative to the directory of this file. A name uses only `A-Z a-z 0-9 . _ -`. |

A host without `ssh` that gives `identity`, `ssh_options` or `connect_timeout_s`, a relative `root` or `identity` and a time limit of 0 are `WRK0201`. A host that is not in the file is `WRK0202`, an engine that its host does not list `WRK0203`.

```toml
[host.remote]
ssh = "user@remote-host"
identity = "~/.ssh/id_offload"
connect_timeout_s = 10
command_timeout_s = 300
copy_timeout_s = 86400
start_timeout_s = 120
root = "/srv/offload"
engines.test = "engines/test.toml"
```

## Engine manifest

| Key | Type | Required | Meaning |
|---|---|---|---|
| `name` | string | yes | The engine name; the same as its key under `engines` (`WRK0204` otherwise). |
| `version` | string, not empty | yes | The version the engine on the host must report. |
| `entry` | string, or list of strings | yes | The program on the host, or the program and its first arguments. The runner appends `--job <job dir> --cas <store dir>`. |
| `accepts` | list of `{ format, version }` | no | The formats of the input documents it takes. Absent: no input is checked. |
| `produces` | `{ format, version }` | no | The format of its main output, for the reader; the runner does not check it. |

A manifest larger than 1 MiB, an unknown key, an empty `entry` or `version` and a `name` that differs from its key are `WRK0204`.

## The host

The root of a host holds two folders:

- `cas/<blake3>`: the store. A file is named by the blake3 hash of its content, 64 lower-case hex digits. A file is written under a temporary name `.tmp-<hash>-<token>`, checked, and renamed into place, so a name always holds the content of its hash as it was sent. The check on the host is the whole-file checksum of rsync (`rsync -c -n`, the checksum rsync and the host agree on, not blake3), against the local file whose blake3 hash names it; the local file is hashed again after the copy. With the local transport the copy is hashed with blake3.
- `jobs/<job id>/`: one folder per job. A submit writes `request.json` (from its standard input), `status.json` (`queued`), `nonce` (a token of 16 hex digits that no other submit makes) and an empty `out/` in a temporary folder and renames it into place; the rename fails when another submit made the folder first, and that submit then follows the job of the other. The start script starts nothing when the `nonce` of the folder is not the one its submit wrote (another submit replaced the folder meanwhile; the submit then follows that job). Else it adds `pid`, `log.txt` (the standard output and error of the engine) and `end`. `pid` is the pid of a shell in a session of its own, so it is also the process group; the engine is its child in that group (under a wall-clock limit, the child of `timeout --foreground`, which keeps it there; without `--foreground` `timeout` makes a group of its own, and a cancel would not reach the engine). The pid in `status.json` is the one of the engine. The shell ignores `SIGTERM`, waits for the engine and then writes `end`: its exit status and the time, in seconds since the epoch by the clock of the host. Only a `SIGKILL` of the shell (a cancel past its grace) leaves no `end`. The engine writes `status.json` and `result.json`. A job run again keeps the folder of the run before as `<job id>.prev`; the swap holds the lock folder `<job id>.lock` and only replaces the folder whose `nonce` the submit saw. A lock folder older than `start_timeout_s` is taken over: it is renamed away first, which only one process can do, then made again. A probe that finds the folder missing while its lock folder exists (a swap or a clean under way) looks again for up to 5 s.

How a job reads, from its folder: a result decides (done, failed, cancelled); else a `cancelled` status; else a live engine (queued or running); else a folder without `pid` younger than `start_timeout_s` (queued, starting); else an `end` with the exit status of `timeout` at the wall-clock limit (124 or 137), a limit set and a run time of at least the limit (wall limit; an engine killed by signal 9 before the limit also exits 137, and is died); else died. The run time of an ended job is from the pid file to `end`, so the phase and the run time of an ended job are read from its files alone, not from the clock; they change only when the folder changes (a rerun or a clean). A job that ended without success, or a starting one, and whose engine still lives is followed, never started again.

A cancel signals the process group of `pid`: `SIGTERM`, `SIGKILL` after 10 s when the group still lives. A starting job (no `pid` yet) has no process to signal and is `WRK0237`. A clean refuses a job that runs or starts (`WRK0216`); it takes the lock of the folder and removes the folder and `<job id>.prev` only when the folder still has the `nonce` it looked at, else nothing is removed (`WRK0238`).

The runner reaches the host only with these programs, so the host needs them: a POSIX `sh` as the shell of the login (with `ssh`), `mkdir`, `rmdir`, `mv` with `-T`, `rm`, `cat`, `tr`, `head` and `tail` with `-c`, `stat` with `-c`, `date` with `+%s`, `kill`, `sleep`, `tr`, `grep` with `-qxF`, `setsid`, `nohup` and the GNU coreutils `timeout` with `--foreground` (for a wall-clock limit), and the file `/proc/<pid>/cmdline` (a Linux host). With `ssh`, this machine needs `ssh` and `rsync`, and the host `rsync`. A program missing here is `WRK0231`; one missing on the host is `WRK0205` with the error of the shell.

## Job files

Every job file is JSON of at most 256 KiB. The runner writes `request.json`; the engine writes `status.json` and `result.json`, each under a temporary name that it renames into place. The runner reads every file of the host as untrusted: a file over the cap, a file that is not JSON of the forms below, an output name that is not a plain file name, is `result.json` or starts with `.` (the files of a fetch), or a hash that is not 64 lower-case hex digits is `WRK0214`, and nothing of it is used. Unknown members of `status.json` and `result.json` are ignored, so an engine may add its own. Text of the host that reaches a message or the terminal (the log tail, a status message, a metric name) has its control characters written as escapes. A fetch copies an output only up to the size its result states (`WRK0207` for a larger one).

What the runner still trusts on the host: the content of an object of the store (named by the hash it had when it was sent or written; it is not hashed again when a request names it, and a fetched output is), and the `request.json` of an existing job, whose hash is the job id and which a reused or followed job does not send again.

### `request.json`

Canonical JSON: keys sorted, no white space. The job id is the blake3 hash of these bytes, so an equal request is the same job.

| Member | Type | Meaning |
|---|---|---|
| `format` | string | `sc.offload.request`. |
| `version` | integer | `1`. |
| `engine` | `{ name, version }` | The engine and the version its manifest pins. |
| `inputs` | object | `{ blake3, bytes }` per input name; each file is in the store. |
| `params` | object | The parameters of the engine. An engine fails with code `param` on a key it does not know. |
| `limits` | `{ wall_s, iterations }` | The wall-clock limit in seconds, enforced on the host by `timeout`, and the iteration budget of the engine; `null` is none. |
| `resources` | `{ gpus, threads }` | What the job asks for. |

### `status.json`

| Member | Type | Meaning |
|---|---|---|
| `state` | `queued`, `running`, `done`, `failed` or `cancelled` | Where the job is. |
| `pid` | integer, optional | The pid of the engine. |
| `started`, `updated` | number, optional | When the engine started and when it wrote the status, in seconds since the Unix epoch by the clock of the host. |
| `progress` | `{ step, of, metrics }`, optional | Steps done, steps planned, and the last numeric metrics by name. |
| `message` | string, optional | A message for the user. |

### `result.json`

| Member | Type | Meaning |
|---|---|---|
| `state` | `done`, `failed` or `cancelled` | How the job ended; `queued` or `running` is `WRK0214`. |
| `code` | string, optional | The failure code: `version` (`WRK0208`), `param`, `gpu` or `gpu_busy` (`WRK0213`), `wall` (`WRK0211`), or the engine's own (`WRK0209`). |
| `message` | string, optional | A message for the user. |
| `engine` | `{ name, version }` | The engine that wrote it; a version other than the request's is `WRK0208`. |
| `metrics` | object, optional | The metrics of the run. |
| `outputs` | object, optional | `{ blake3, bytes }` per output name; the engine put each file into the store. |

## Inputs

An input of `offload.submit` is one of:

| Form | Meaning |
|---|---|
| `{ "name": ..., "path": ... }` | A local file. It is hashed here and sent when the store lacks it. |
| `{ "name": ..., "blake3": ... }` | An object already in the store. Nothing is sent; a missing object is `WRK0222`. |
| `{ "name": ..., "from": "<job id>:<output>" }` | An output of a done job of the same host. A job the host does not have is `WRK0215`, one that is not done `WRK0223`, an output it does not have `WRK0224`. |

An input that starts like a JSON object (its first two characters that are not white space are `{` and then `"` or `}`) is parsed as a stream up to 256 MiB, the manifest cap of the [placement bundle](/formats/placement-bundle/), keeping only the top-level `format`, `version` and `columns`, wherever they sit. It is a document when it has a string `format` and an integer `version`; `columns` may be absent (no column files). An input that starts like a JSON object and is larger than the cap is `WRK0233`, one that is not valid JSON is `WRK0241`, and `columns` that are not an object of `{ blake3, file }` entries are `WRK0234`. Any other input is a plain file. A document of the store is copied into a private folder of this machine (mode 0700), checked against its hash (`WRK0207`), parsed and removed. When the engine manifest lists `accepts`, the format and version of a document must be among them (`WRK0225`) and inputs that are not documents are named in the note `WRK0227`; when it lists none, the note `WRK0240` says for each input whether it was taken as a document or a plain file. The files its `columns` name by `blake3` belong to it: those of a local document are hashed and sent with it (a file that is missing or has another hash is `WRK0226`), those of a stored document must be in the store (`WRK0222`).
