# Approvals that could be scripts

Each job an agent asked the user's approval for, and whether a safe or reported script should do it instead (the user-level `AGENTS.md`, "Every approval asked: is it a script?").


## Force-push a rebased feature branch

- **2026-12-02 20:03+11:00, miha/engineer:** `git push --force-with-lease=<branch>:<old tip> origin <branch>`, after a feature branch was rebased onto `main` while origin still had its pre-rebase commits
- **Why a script may fit:** `git-update-branch` refuses this case ("origin has commits on <branch> that this branch lacks"), even when those commits are only the rebased ones' old twins; it may recur each time a reviewed branch is rebased
- **The narrow job:** push a non-`main` branch with a lease on origin's tip, only when every commit origin has that the branch lacks has a patch-equal twin on the branch (`git cherry`)
- **the user's answer:** not yet asked


## Clear old microprotocol test folders

- **2026-12-06 09:50+08:00, miha/engineer (154826):** `find .../tmp -maxdepth 1 -type d -name 'microprotocol-test-*' -exec chflags -R -P nouappnd {} +`, then the same `find` with `rm -rf`
- **Why:** their audit files are append-only, so neither the sandbox nor a plain `rm` could delete them
- **Script?** Not proposed: a one-off for a backlog of leftovers; if the test runs keep leaving such folders, the fix belongs in the tests' teardown, not in a script
- **the user's answer:** approved each prompt
