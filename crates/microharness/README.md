# microharness

The shipped binaries (`fx-microharness`, and its aliases `mica`, `fx-microagent` and `microagent`) live
here, not in `microharness-core`: each routes a session --- the terminal UI's
launcher takes every one that is not a direct `--jsonl` (the parent-side
fast exits fall through to the harness's entry), and the launcher re-execs
this same binary as `--jsonl --ui-host` and pumps the wire.

The split exists because Cargo dependencies are package-level: with the
bins inside `microharness-core`, that crate could never drop its terminal
dependency. `microharness-core` links no terminal code in any configuration;
this package is the only one that sees the core and a front end. The
integration tests and their goldens moved here with the binaries ---
what they exercise is literally what ships. The terminal UI itself is
fx-microscope (MICS), its own repository.
