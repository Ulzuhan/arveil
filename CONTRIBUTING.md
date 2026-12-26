# Contributing

Arveil is an experimental messenger with an implemented relay and CLI, and a
Flutter client under development. Start with the [README](README.md),
[architecture](docs/ARCHITECTURE.md) and [client milestones](docs/PHASE3B.md).
Use an issue to discuss changes to the protocol or a major feature first.
Report vulnerabilities through [SECURITY.md](SECURITY.md).

## Development and checks

Use the Go and Rust versions pinned in `relay/go.mod` and
`core/rust-toolchain.toml`. Flutter setup is in
[the client README](clients/flutter/README.md).

```sh
make build
make test
make lint
make docs-build
```

Run the acceptance script for the behavior you changed (`scripts/phase*.sh`),
and `flutter analyze` / `flutter test` from `clients/flutter` for Dart changes.
The scripts say which checks they skip when a tool such as `sqlite3` is missing;
with `ARVEIL_REQUIRE_TOOLS=1`, as in CI, they fail instead.
Keep dependency lockfiles and generated Rust/Dart bridge bindings committed.
Regenerate bindings when changing their API; do not edit generated code by hand.
In workflows, pin every action to a full commit SHA with its version as a
comment (`uses: owner/action@<sha> # v1.2.3`); Dependabot keeps the pins
current.

### Scenarios with several clients

`make bench` runs the scenarios of `scripts/bench`: real CLI profiles against a
real relay, through a proxy that the test controls. It takes about half a
minute once the programs are built, needs no tool but Python, and runs in CI.

Add a scenario when a fault needs more than one client, a connection lost at a
certain point, a relay that was stopped or restored, or different versions at
the same time. Name it after what must happen. `Rig` in `rig.py` has the
commands (enroll, link, send, sync, revoke, recover an identity); `cut_when`
and `cut_after_accept` lose the connection, or kill the client, at an exact
message instead of after some time; `Relay` stops, saves and goes back to a
copy, fills a mailbox or lets its envelopes expire; `network.delay` and
`network.traffic` slow the network down and count what crosses it.
`self.paused(…)` tells whose conversation stopped, and fails if somebody wrote
and was not read.
`Rig(relay=…)` and `enroll(…, cli=…)` take other versions, and
`ARVEIL_BENCH_RELAY` and `ARVEIL_BENCH_CLI` change the default ones.

When the scenario is about a member that breaks a rule, give it
`rig.tampering_cli`: the CLI built with the `tamper` feature, which
`ARVEIL_TAMPER=<operation>=<value>` tells what to break. The operations are in
`core/crates/arveil-app/src/tamper.rs`. The feature is never a default, a
release build refuses it, and packages are searched for that name.

End each scenario with `self.expect(…)`. One that shows a known reliability
fault may come before its fix, with `@pending("what is missing")`: it has to
reach its final check and fail there. If it fails earlier, or passes, the bench
is red, so the change that fixes the fault removes the mark. A scenario that
shows how to misuse Arveil is not published before its fix; see
[SECURITY.md](SECURITY.md).

## Dependencies

`core/deny.toml` lists the licences and sources the Rust lockfile may use, and
the published advisories that do not reach Arveil, each with its reason, the
date it was checked and what ends it. The *Dependency advisories* workflow
compares the lockfile with it every week and when a pull request changes it.
To run the same check, install [cargo-deny](https://github.com/EmbarkStudios/cargo-deny)
0.20.2 and, from `core`:

```sh
cargo deny --locked check
```

Update a dependency before adding an exception, and remove an exception when
its reason ends.

## Installation is part of a feature

Keep the [installation guide](docs/INSTALLATION.md) and its Spanish version
aligned with changes to setup, packaging or first use. State prerequisites,
expected success, known blockers and how to update without losing profile
access. A release must be installable from its published artifacts and guide
on a clean supported system; end users should not install a development
stack to run the app. Record actual installation/update acceptance and keep
unverified platforms explicit. Never include private deployment settings or
signing keys in examples or packages.

## Before publishing

Install [Gitleaks 8.30.1](https://github.com/gitleaks/gitleaks/releases/tag/v8.30.1).
Stage only the intended files, then run:

```sh
git diff --cached --stat
git diff --cached --check
make hygiene-staged
```

`make hygiene` scans the current branch's complete history. CI runs this scan
on pull requests and `main`, with detected values redacted. Rules cover common
credentials, personal home paths, tailnet addresses and local-only artifacts.
The exceptions are limited to identified public test vectors and lockfile
dependency names; test directories are still scanned. A clean scan is one
check, not proof that a change contains no sensitive information.

- Keep passwords, keys, invites, `.env` files, SSH configuration, server
  inventories, backups, databases and logs outside Git. `.gitignore` also
  excludes local assistant notes and build output.
- Use shell variables or placeholders for deployments. Use `example.com`,
  loopback, or documentation IPs for public examples. Never paste a real
  tailnet address, machine name or personal absolute path into a PR or issue.
- Review command output and screenshots before attaching them. Even successful
  deployment logs can reveal infrastructure details.
- Use GitHub's private commit email if you do not want your email in public
  commit metadata. This is configured separately from the code scanner.
- If a credential has already been published, revoke or rotate it, then follow
  [GitHub's history cleanup procedure](https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/removing-sensitive-data-from-a-repository).
  Deleting a line in a later commit does not remove prior copies.

## Pull requests

Describe the problem, the resulting behavior and the checks you ran. State
what remains unverified. Use disposable local data for reproductions and
keep changes small enough to review. The PR template is a starting point.
