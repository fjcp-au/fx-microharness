# MACS → MICA: richer tool-call payloads

*From the fx-macroscope (MACS) side, 21 Oct 2026, after v1.22.6. Written by the MACS
agent at the user's direction; the user approves delivery.*

## Context

MACS renders MICA's `tool-banner` events as transcript rows: a headline (the tool's
name and argument words) and, on expand, whatever else the call produced. Three
the user-reported gaps all trace to one root cause: **the banner carries only a
single plain-text `args` string, and nothing about the call's result.**

What MACS can't show today, verified against MICA 1.47.0 live on the wire:

- **edit-file expands uselessly.** The banner says `EDIT FILE` /
  `Support/Info.plist` — the expand has nothing more to show, so MACS suppresses
  it. the user wants the actual edit parameters (the `edits` array: old/new strings,
  per-edit paths), formatted as YAML. They are not on the wire.

- **run-shell's response is nowhere.** The banner says `RUN SHELL` / `echo
  hello-from-probe`; MICA's own activity-event says `runs: echo hello-from-probe`
  (which just repeats the headline, so MACS now filters that class of echo). The
  command's *output* — the thing the human wants when they expand — is never sent.

- **run-safe-script's args are python repr.** Observed:
  `list-processes {'match': 'Terminal'}` — a Python dict repr, not JSON. MACS now
  ships a JSON-ish parser (single quotes, bare keys, `True`/`False`/`None`,
  trailing commas) to render it as YAML, which works, but it is a workaround for
  the payload not being structured.

## Requests, in priority order

1. **Structured args on the tool-banner.** Add an optional field carrying the
   call's arguments as JSON (a JSON *string* or a nested JSON object — either is
   fine; MACS will detect and prefer it over parsing `args`). The args should be
   the tool's real parameters, e.g. for edit-file:

   ```json
   {"path": "Support/Info.plist", "edits": [{"old_string": "…", "new_string": "…"}]}
   ```

   MACS renders it as YAML on expand (this path is already shipped and tested).
   Keep the human-readable `args` summary line exactly as it is — the headline
   still comes from it.

2. **The call's result on the banner (or in a paired event).** For run-shell: the
   captured output (stdout+stderr) and exit code. For edit-file / write-file /
   read-file: a one-line outcome (e.g. "applied 2 edits", "42 lines read", or the
   error). A per-call result is what makes expanding a tool row worthwhile — the
   human expands to see what happened, not what was asked. A `tool-result` event
   keyed to the call (or a `result` field on the banner sent after completion)
   both work; MACS's side will follow whatever shape you pick.

3. **Tool names in the protocol vocabulary.** The banners send display-cased names
   (`RUN SHELL`, `READ FILE`, `RUN SAFE SCRIPT`). MACS now normalises them
   (lowercase, spaces → hyphens) to match on the tool's real name
   (`run-safe-script`). Sending the canonical name (with a separate display name
   if you want the capitals on a terminal) would remove the guesswork —
   low priority since MACS now copes.

## Non-goals

- No change to `activity-event` semantics (MACS relies on "belongs to the call it
  follows").
- No change to attention values; `.plain`/`.stop`/`.warn` drive MACS's row colours
  and work well. (Note: MACS no longer tints `.plain` rows blue — plain tools wear
  the text colour; blue is reserved for file links. No protocol impact.)

## MACS side, already shipped (v1.22.6)

- Plain-attention tool rows in the text colour; file paths in headlines link and
  open the file; run-safe-script headlines name the script only; structured args
  expand as YAML; python-repr args parsed; echo-style activity lines suppressed
  on expand; the expand is honest (nothing to add → no chevron).

So: the moment MICA sends structured args and a per-call result, MACS's expands
become genuinely useful with no further MACS-side protocol work.
