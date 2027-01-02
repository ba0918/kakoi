# Getting started

This page takes you from installing to a profile of your own. The [README](../README.md)
has the short version; the [command line](cli.md) and [policy](policy.md) pages have the
reference.

## Install

```sh
mise use -g github:ba0918/kakoi
```

Every release carries a statically linked binary for Linux on x86_64, so this needs no Rust
toolchain and nothing on the machine for the binary to link against. Without `mise`, take the
archive from the [latest release](https://github.com/ba0918/kakoi/releases/latest), check
it against the `.sha256` beside it, and put `kakoi` on your `PATH`. Building from source
instead needs a Rust toolchain (1.85 or later):

```sh
cargo install --git https://github.com/ba0918/kakoi --locked
```

`bwrap` 0.9.0 or later must be on `PATH`; on Debian and Ubuntu it is the `bubblewrap` package.
`kakoi` runs on Linux on x86_64, including WSL2.

That is the whole installation. With no profile written anywhere, `kakoi -- COMMAND`
starts on the built-in default: the bundled
[`examples/profile/default.toml`](../examples/profile/default.toml), compiled into the binary.
Where the plan would name the profile file, it says `kakoi init` instead.

## Allowing the user namespace on Ubuntu 24.04 and later

`kakoi` always unshares a user namespace, so every launch depends on being allowed to
create one. Ubuntu 24.04 restricts that by default: an unconfined program may create a user
namespace, but the capabilities inside it are denied, and setting the mounts up is the next
thing `bwrap` does. The launch then fails with `bwrap`'s own message and exit code rather than
a `kakoi` diagnostic, commonly `bwrap: setting up uid map: Permission denied`.

Whether the restriction applies:

```sh
sysctl kernel.apparmor_restrict_unprivileged_userns
```

`1` means it does. A machine with no such key does not carry the restriction at all.

What has to be allowed depends on the network mode:

- `host` and `none` need it for `bwrap` only.
- `filtered` needs it for `kakoi` as well: `kakoi` and `pasta` create user namespaces outside
  `bwrap`, where a profile for `bwrap` does not reach. With the restriction on and no profile for
  `kakoi`, a `filtered` launch stops with exit code 125 before the command runs, saying

  ```
  kakoi: bwrap: start pasta: create user/network namespace: Permission denied (os error 13)
  ```

There are two ways to allow it. Loading AppArmor profiles, as the next two sections do, leaves
the sysctl on; what the profiles for `kakoi` open, and to which programs, is described
[below](#install-a-profile-for-kakoi). [Turning the restriction off](#turn-the-restriction-off)
covers every mode at once, and every other program on the machine with it.

Ubuntu describes the restriction in the
[24.04 release notes](https://documentation.ubuntu.com/release-notes/24.04/).

### Load Ubuntu's profile for `bwrap`

Ubuntu ships a profile for `/usr/bin/bwrap`, `bwrap-userns-restrict`. See whether it is loaded
already:

```sh
sudo grep '^bwrap ' /sys/kernel/security/apparmor/profiles
```

If that prints nothing, install it from the `apparmor-profiles` package and load it:

```sh
sudo apt install apparmor-profiles
sudo install -m 644 /usr/share/apparmor/extra-profiles/bwrap-userns-restrict /etc/apparmor.d/
sudo apparmor_parser -r /etc/apparmor.d/bwrap-userns-restrict
```

**A command that sandboxes itself then cannot start inside the isolation.** The profile
lets `bwrap` make a user namespace and denies the same to whatever `bwrap` starts, so an LLM
CLI carrying a bubblewrap sandbox of its own stops with `bwrap: No permissions to create new
namespace`. To run such a command, install the nested profile below. Setting the sysctl to `0`
does not undo it: the profile is still loaded, and a confined `bwrap` stays confined. Undoing it
means unloading the profile and, only if you copied the file in the step above, deleting it:

```sh
sudo apparmor_parser -R /etc/apparmor.d/bwrap-userns-restrict
sudo rm /etc/apparmor.d/bwrap-userns-restrict
```

Do not unload it while you use the filtered profile below: it is what keeps the restriction on the
commands inside the isolation.

### Install a profile for `kakoi`

This repository has two profiles for `kakoi`, and you install one of them:

| | [`apparmor/kakoi`](../apparmor/kakoi) (filtered) | [`apparmor/kakoi-nested`](../apparmor/kakoi-nested) (nested) |
|---|---|---|
| `filtered` launches | allowed | allowed |
| Commands inside the isolation | Ubuntu's restriction still holds them, on the two conditions below: they get no capabilities in a user namespace they create | anything started through `kakoi` can create a user namespace and hold capabilities in it, except that a program with an AppArmor profile of its own keeps it and stays limited by it |
| A command that creates a user namespace inside the isolation, such as `bwrap` or `unshare -Ur` | fails, on the same conditions | runs |

The filtered profile keeps the restriction on the commands inside only while Ubuntu's profile for
`bwrap` is loaded and the `bwrap` that `kakoi` uses is `/usr/bin/bwrap`. A `bwrap` at another path,
found earlier on `PATH`, is not covered by Ubuntu's profile.

The outcomes in the table were observed on Ubuntu 26.04 (AppArmor 5.0.2), with a `pasta` installed under the
home directory as [Installing pasta](pasta.md) describes.

Choose the nested profile only when you run a command that creates user namespaces inside the
isolation, such as an LLM CLI with a bubblewrap sandbox of its own. Otherwise choose the filtered
one. Use the filtered profile together with Ubuntu's profile for `bwrap`, loaded
[as above](#load-ubuntus-profile-for-bwrap): that profile is what keeps the restriction on the
commands inside.

1. Fetch the profile you chose, in an empty directory:

   ```sh
   cd "$(mktemp -d)"
   curl -fsSL -o kakoi https://raw.githubusercontent.com/ba0918/kakoi/main/apparmor/kakoi
   ```

   For the nested profile, fetch `apparmor/kakoi-nested` instead, under the same local name:

   ```sh
   curl -fsSL -o kakoi https://raw.githubusercontent.com/ba0918/kakoi/main/apparmor/kakoi-nested
   ```

2. Change the path on the `profile` line to where your `kakoi` is. AppArmor applies the profile
   by that path. For a `kakoi` installed with `mise`:

   ```sh
   sed -i '/^profile kakoi /s|/usr/local/bin/kakoi|@{HOME}/.local/share/mise/installs/github-ba0918-kakoi/*/kakoi|' kakoi
   ```

   The `*` stands for the version, so updating `kakoi` needs no new edit. If your `kakoi` is at
   `/usr/local/bin/kakoi`, leave the line unchanged. Anywhere else, write the real path of the
   binary, not a symbolic link to it: AppArmor matches the path a link resolves to. For `mise`,
   the path above is the real one.

   Check the line. It should show the path of your `kakoi`, and `/usr/local/bin/kakoi` only if
   that is where it is:

   ```sh
   grep '^profile kakoi ' kakoi
   ```

3. Install and load it:

   ```sh
   sudo install -m 644 kakoi /etc/apparmor.d/kakoi
   sudo apparmor_parser -r /etc/apparmor.d/kakoi
   ```

Both profiles are named `kakoi` and go to the same file, so installing one replaces the other. To
remove whichever is installed, unload it and delete the file:

```sh
sudo apparmor_parser -R /etc/apparmor.d/kakoi
sudo rm /etc/apparmor.d/kakoi
```

Neither profile stops another program on the host, running as the same user, from getting the user
namespace permission through `kakoi`. For example, a program `kakoi` starts from `PATH`, such as
`pasta`, takes the permission over when it has no profile of its own, so a fake `pasta` placed
earlier on `PATH` gets it too. This is outside what `kakoi` protects: the host, including that
`PATH`, is the trusted side of [the trust boundary](security.md#the-trust-boundary), and only the
isolated process is not.

### Turn the restriction off

Without any profile, the restriction can be turned off for the whole machine:

```sh
sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0
```

This lasts until the next boot; a line in `/etc/sysctl.d/` keeps it. It is the blunt one: the
restriction stops applying to every unconfined program, not only to `kakoi` and `bwrap`. CI checks
on Ubuntu 24.04 that, with no profile for `kakoi`, a `filtered` launch stops as quoted above while
the restriction is on and runs once it is off.

## The first launch

Two things are empty on a machine you have just installed on:

- `/tmp` is replaced by an empty directory, and the shared `/tmp/kakoi` does not exist
  yet. Nothing passes through `/tmp` until you or your shim creates that directory;
  `kakoi` never does.
- `~/.config/gh` is hidden, so a `gh` inside the isolation is not authenticated. See
  [Pass a GitHub token](#pass-a-github-token) below.

## The configuration directory

The configuration directory is `$XDG_CONFIG_HOME/kakoi` when that variable holds an
absolute path, and `~/.config/kakoi` otherwise. It holds two things:

- `profile/NAME.toml`, the profiles `--profile NAME` selects (`default` when the option is left
  out);
- `secrets/`, the place for secret files. It is always hidden inside the isolation.

The built-in default is used whenever `profile/default.toml` is simply not there. That includes
the time while `XDG_CONFIG_HOME` points into dotfiles you have not cloned yet on a new machine.
Anything else in the way, such as a broken symbolic link or a regular file where a directory
belongs, stops the launch with a `policy` diagnostic instead, so a profile that broke is never
quietly replaced by the wider default. A profile named with `--profile NAME` never falls back
either.

## Write the boundary out and edit it

`kakoi init` writes the built-in default to `<configuration directory>/profile/default.toml`,
creates the configuration directory and its `profile/` and `secrets/` components (`secrets/`
is mode 0700; `profile/` and the written file follow your umask), and prints the path of the
file it wrote:

```sh
$EDITOR "$(kakoi init)"
```

It refuses to replace anything already at that name and has no `--force`: remove the file first
if you want it back. `kakoi init NAME` writes `profile/NAME.toml`, which `--profile NAME`
then selects.

## Read what the default gives you

The default is written for WSL2. It hides the Windows drives under `/mnt`, `/run/WSL`, `/mnt/wslg`,
`/tmp`, `/run/user`, and the usual credential directories; opens the workspace and the worktree for
writing; and drops the credential-shaped environment variables. Read the file `init` wrote, or
run

```sh
kakoi --print-plan -- true
```

to see what it makes of the machine you are on: what is writable, read-only, or hidden, and
which environment variables change. `--print-plan=full` prints the whole plan: the merged
policy, each mount item's real path and origin, the whole environment, the resolved command,
and the `bwrap` arguments; `--print-plan=json` is one line of JSON for LLM agents and tools. The plan is described on the
[command line](cli.md#the-plan) page.

## Pass a GitHub token

Uncomment the `secrets` line in the profile `init` wrote:

```toml
[secrets]
GH_TOKEN = "${config_dir}/secrets/gh-token"
```

and put the token in `<configuration directory>/secrets/gh-token`, one line. `secrets/` is always
hidden inside the isolation, so the file cannot be read from in there; the value arrives as the
environment variable named on the left of the line. [Secrets](policy.md#secrets) has the rules
for the file.

## Next steps

- **Wrap a command** so that every invocation of `codex` (or another CLI) goes through
  `kakoi`: see [Wrapping a command](shim.md).
- **Let an agent fit the profile to this machine** with the
  [`kakoi-setup`](../skills/kakoi-setup) skill: see
  [the setup skill](shim.md#the-setup-skill).
- **Read the placement rules** before moving the configuration directory into dotfiles: see
  [Paths that are refused](policy.md#paths-that-are-refused).
