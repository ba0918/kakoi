# kakoi

`kakoi` runs a command inside a [bubblewrap](https://github.com/containers/bubblewrap)
mount namespace shaped by a small TOML policy, and returns the command's exit code unchanged.
It is built for one job: running an LLM CLI (Codex, Claude Code, opencode) against one
repository without handing it the rest of your home directory, your credentials, or the sockets
that carry them.

> **Not a replacement for a container or a VM.** `kakoi` shares the host's kernel, trusts
> the host it is started from, and sets no resource limits. It narrows what an agent can see and
> touch during everyday work; it does not make an untrusted program safe to run. See
> [Security model](#security-model).

## Why

- **The boundary sits outside the CLI.** An agent CLI's own sandbox is a setting of the CLI: it
  changes with its version, its configuration, and the flags it was started with. `kakoi`
  wraps the whole process from the outside, so the boundary is yours and stays the same whatever
  the CLI decides.
- **Light enough for every launch.** One binary, one `bwrap` call, no daemon, no image, no
  persistent state. `cd` into the repository and run.
- **A trust boundary you can state in a sentence.** The host is trusted; the isolated process is
  not. The policy decides what the process can write and what it cannot see, and the exceptions
  are written down as [known gaps](docs/security.md#known-gaps) rather than left implicit.

## Requirements

- Linux on x86_64, including WSL2 (no aarch64 yet)
- `bwrap` 0.9.0 or later on `PATH`, installed as a normal (non-setuid) binary and run as a user
  other than root (the `bubblewrap` package on Debian and Ubuntu is such an installation)
- On Ubuntu 24.04 and later, permission for `bwrap` to use a user namespace: the restriction is
  on by default, and every launch needs the namespace. See
  [Allowing the user namespace](docs/getting-started.md#allowing-the-user-namespace-on-ubuntu-2404-and-later).
- For the `filtered` network mode only: `pasta` (the `passt` package; tested with Debian
  unstable `0.0~git20261223.4f22a85-1`), `nft` (nftables), and `/dev/net/tun`.
  A distribution's `pasta` can be too old; [Installing pasta](docs/pasta.md) shows how to check
  yours and build a newer one.
  On Ubuntu 24.04 and later `kakoi` itself also needs permission to use a user namespace: the
  `bwrap` profile is not enough, and
  [a profile for `kakoi`](docs/getting-started.md#install-a-profile-for-kakoi) grants it.
  `host` and `none` need none of these.
- A Rust toolchain, 1.88 or later, only to build from source

## Install

```sh
mise use -g github:ba0918/kakoi
```

Every release carries a statically linked binary for Linux on x86_64: nothing to build, and no
library it has to find on your machine. Without `mise`, take the archive from the
[latest release](https://github.com/ba0918/kakoi/releases/latest), check it against the
`.sha256` beside it, and put `kakoi` on your `PATH`. To build from source instead:

```sh
cargo install --git https://github.com/ba0918/kakoi --locked
```

That is the whole installation. With no profile written anywhere, `kakoi -- COMMAND`
starts on the built-in default, a profile written for WSL2 and compiled into the binary.

## Quick start

```sh
cd ~/work/project
kakoi -- codex               # run codex inside the isolation, on the built-in default
$EDITOR "$(kakoi init)"      # write the default profile out and edit it
kakoi --print-plan -- codex  # show what would be mounted, hidden, and set; run nothing
```

Two things are empty right after installing: `/tmp` is replaced by an empty directory (only
`/tmp/kakoi` is shared with the host, and you or your shim create it), and `~/.config/gh`
is hidden, so `gh` inside the isolation is not authenticated. [Getting started](docs/getting-started.md)
covers both, along with the configuration directory and how to pass a GitHub token.

## Policy example

A policy file is TOML. Every section is optional, and an empty file is a valid policy.

```toml
[mounts]
rw      = ["${worktree}", "${git_common_dir}", "~/.cache"] # writable
rw-copy = ["~/.gitconfig"]                                 # writable inside, unchanged outside
ro      = ["~/.codex/AGENTS.md"]                           # read-only
hide    = ["~/.ssh", "~/.aws", "/tmp"]                     # empty inside

[[mounts.scan]]                       # hide .env files anywhere in the worktree
root  = "${worktree}"
names = [".env", ".env.*"]

[env]
unset = ["SSH_AUTH_SOCK", "*_TOKEN", "*_API_KEY"]

[secrets]                             # the file's content becomes GH_TOKEN; the file is hidden
GH_TOKEN = "${config_dir}/secrets/gh-token"
```

The bundled [`examples/profile/default.toml`](examples/profile/default.toml) is the WSL2-oriented
built-in default, and [Writing a policy](docs/policy.md) explains each key. It uses `mounts`
(`rw`, `rw-file`, `ro`, `hide`, `scan`, `hide-mounts`), `network.mode`, and `env.mode` and
`env.unset`; `secrets` and a `commands.guard` rule for `git` are commented examples, and
`rw-copy`, `env.pass`, `env.set`, `env.path-prepend`, and `git.instead-of` are not used.

For a stricter start, `kakoi init NAME --example listed` writes out
[`examples/profile/listed.toml`](examples/profile/listed.toml): with `mounts.mode = "listed"`
only the base (`/usr`, `/etc`, ...) and the places the policy lists are there inside, so the
sockets under `/run` and the rest of your home do not exist. `commands.mode = "listed"` narrows
the programs that can start as well; see
[Showing only what is listed](docs/policy.md#showing-only-what-is-listed-mountsmode).

## Rust embedding API

External Rust packages can use `kakoi-runtime` through a path dependency. It reexports the
policy input types and provides preparation, spawn, stop handles, finite events, and synchronous
or runtime-independent asynchronous waits. Policy-only consumers can depend on `kakoi-policy`.
The API is experimental; these packages are not distributed through crates.io.

Call `dispatch_helper()` at the beginning of a synchronous `main`, before application or async
runtime initialization. Helpers reexecute the consumer binary, including its pre-main
initializers. Embedded runs require a readable executable and bwrap's `--bind-fd` and
`--ro-bind-fd` features; they do not change the CLI's existing requirements. Helper copies cost
memory proportional to binary size and placement count, and dynamically linked helpers need
their dependencies visible under the policy. They are not automatically exposed.

See the [API guide](docs/guide/maintainer/library-api.md) and the standalone
[policy](examples/library-policy/README.md), [sync](examples/library-sync/README.md), and
[async](examples/library-async/README.md) packages. `Running` owns the isolation: dropping it
starts shutdown without waiting; `wait()` returns the retained result after cleanup. A
`StopHandle`, event receiver, or pipe does not keep the isolation alive.

## How it works

Up to three written layers are merged, lowest first, and the upper layer wins:

1. the **profile**, `profile/NAME.toml` in the configuration directory (`--profile NAME`,
   default `default`);
2. a **policy file** given with `--policy-file PATH`;
3. the **command line**: `--rw PATH` and `--hide PATH`.

On top of them is the generated layer: the `hide` items `kakoi` adds at start-up (scan hits,
hidden mounts, existing secret files, and the configuration directory's `secrets/`). A
generated item replaces a written item with the same real path.

The merged policy names mount items with five directives:

| Directive | Inside the isolation |
| --- | --- |
| `rw` | a directory, readable and writable |
| `rw-file` | a single file, writable in place |
| `rw-copy` | a directory or a file, starting from the host's content and writable, with nothing written reaching the host |
| `ro` | a directory or a file, read-only |
| `hide` | a directory becomes an empty directory; a file reads as empty |

Everything the policy does not name is visible read-only. The narrower item wins, so
`hide = ["/tmp"]` with `rw = ["/tmp/kakoi"]` gives an empty `/tmp` with one shared
directory inside it. Paths can use `~` and the variables `${workspace}`, `${worktree}`,
`${git_common_dir}`, and `${config_dir}`.

- **`rw-copy`** is the one to reach for when a tool has to write its own configuration and you
  do not want the result on your machine: the isolation gets a copy of what is at the path,
  writes it freely, and the copy goes when the command ends.
- **Secrets** are read from files, injected as environment variables, and the files are hidden
  inside. The configuration directory's `secrets/` is always hidden.
- **Network** is shared with the host (`host`), cut (`none`), or `filtered`: new connections
  leave only for the destinations, protocols, and ports you allow (by IP, CIDR, or DNS name),
  the host's loopback is reached only through rules you write, and ports are published to the
  host's loopback only when you name them. See [Network](docs/policy.md#network).
- **Environment** is inherited or cleared, then shaped by `unset` patterns, `set`, secrets, and
  `path-prepend`. `KAKOI=1` tells the programs inside that they run in an isolation; `kakoi`
  itself tells a nested run by a read-only mark, and runs the command there under the outer
  isolation, or, with `--nested=isolate`, makes an isolation inside it. See
  [Nesting](docs/cli.md#nesting).
- **Command guards** stop one way of using a program the isolated process starts, such as
  `git push`, while the rest of the program stays usable: a rule under `[[commands.guard]]`
  puts a guard first on `PATH`, and a denied run ends with one line naming the reason and exit
  code 126. A guard is a guardrail against mistakes, not a boundary. See
  [Command guards](docs/policy.md#command-guards).

The process ID, IPC, UTS, and user namespaces are always unshared: a launch is refused where the
kernel cannot create a user namespace. The cgroup namespace is unshared too, except where the
kernel does not support it. `--print-plan` shows
every mount item with the reason it was applied or skipped and how the environment differs from
the host's; `--print-plan=full` adds the merged policy, the final environment with secret values
masked, and the `bwrap` argument list, and `--print-plan=json` is the same as one line of JSON, for
LLM agents and tools.

## Wrapping an LLM CLI

`kakoi` knows nothing about the command it wraps. A shim on `PATH` does the wrapping:

```sh
# ~/.local/bin has to come before the real codex on PATH
curl -fsSLo ~/.local/bin/codex \
  https://raw.githubusercontent.com/ba0918/kakoi/main/examples/shim/codex
chmod +x ~/.local/bin/codex
codex   # now every invocation goes through kakoi
```

The shim finds the real `codex` further down `PATH`, copies its `--cd` and `--add-dir` values to
`--workspace` and `--rw`, and puts `--dangerously-bypass-approvals-and-sandbox` in front, since
the boundary is `kakoi`'s and not the CLI's. `KAKOI_SHIM_OFF=1` runs the real
command outside `kakoi`. To wrap another CLI, copy the template and fill in the tool
section at the top of the file. [Wrapping a command](docs/shim.md) has the details and the
conditions to check on your copy.

The [`kakoi-setup`](skills/kakoi-setup) Agent Skill fits the profile and the shim
to the CLIs installed on your machine:

```sh
gh skill install ba0918/kakoi kakoi-setup
```

Run it outside the isolation, in a mode where your CLI asks before writing; it proposes each
change as a diff.

## Security model

What `kakoi` guarantees, when the launch is not refused:

- the process sees the file system the policy describes, and nothing it hides;
- `rw` and `rw-file` are the only places whose writes the host keeps (an `rw-copy` is writable
  too, and what is written there goes when the command ends);
- the secrets and the credential files the policy names are not readable from inside;
- `ioctl(TIOCSTI)` is blocked, so keystrokes cannot be pushed into your terminal that way;
- in `filtered` mode, new connections leave only for what the policy allows, and a failure of
  the enforcement blocks all traffic rather than letting it through;
- the exit code you get is the command's own, or 126 when a command guard denies the run.

What it does not guarantee:

- anything about the host: `kakoi` trusts the environment it starts in, `HOME`,
  `XDG_CONFIG_HOME`, `XDG_RUNTIME_DIR`, `PATH`, and the current directory among it, so what
  you change there on the host changes which profile is read, where the shared file place is,
  and where the work place is (whether a run is nested is told by a mark inside the isolation,
  not by the environment);
- resource limits (no cgroups) or kernel isolation;
- what an allowed network destination does with the traffic it receives;
- that a command guard, or the `listed` command mode, stops a process that means to get around
  it: both catch mistakes, and a use that must not happen needs a narrower token or `filtered`
  rules;
- that an `rw` area stays harmless afterwards: `.git/hooks` and `.git/config` in a repository
  you later use on the host are yours to review.

The full threat model, the placement checks that refuse a policy file inside a writable area,
and the nineteen [known gaps](docs/security.md#known-gaps) are in
[Security model](docs/security.md).

## Documentation

- [Getting started](docs/getting-started.md): the configuration directory, `init`, the built-in
  default, passing a token, the first launch.
- [Command line](docs/cli.md): options, `--print-plan`, exit codes and diagnostics.
- [Writing a policy](docs/policy.md): every key, paths and variables, layers, secrets, and the
  paths that are refused.
- [Wrapping a command](docs/shim.md): the shim template and the setup skill.
- [Security model](docs/security.md): trust boundary, known gaps, and what is not supported yet.
- [Reference guide](docs/guide/README.md) (Japanese): the complete behaviour, written from
  the checkable specification under `docs/ir/`;
  [`CONTEXT.md`](CONTEXT.md) is the glossary.

## Status

Among the things `kakoi` does not do yet: no cgroup limits, no multicast or
broadcast from the isolation, no aarch64, no protection of `.git/hooks` and `.git/config`, and no shipped
tool-section values for any CLI other than codex. The complete list is in
[Not supported yet](docs/security.md#not-supported-yet).

## License

MIT. See [LICENSE](LICENSE).
