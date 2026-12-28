# Summarising superseded tool results mid-turn: design and go/no-go

**Status:** analysis of 2026-11-19 (+11:00). **Decision recommended: no-go** for building it now. Docs only; nothing here is built. Backlog: fx-agents-arch `20261107051614-miha-micl-milo-mito-cut`, part B (part A, mid-turn compaction at 150k, shipped in miha 2.5.0). Asked for in mail `20261119070122-arch-miha`, with micl's measurements in `docs/token-measure-2026-11-19.md` on fx-microclaude's branch `analysis/token-measure` (`c76118b`).


## The answer

- **No-go as a general feature.** Rewriting an earlier result costs a cache write of everything after it, and that costs more than the reads it saves for any result that is not both large and followed by many calls. Applied to every superseded result it is a net loss (about 4% of a turn's weighted cost on the sample below)
- **It cannot reach where the spending is.** The claude core builds its own request, so the harness cannot rewrite an earlier result there, and every agent in micl's measurements runs on the claude core. Only the micro core could do it, and the measured traffic has none
- **A narrow version exists and pays about 1% to 2%** of a turn's weighted cost, on the micro core only (see "Where it would pay"). That is below the cost of building and keeping a request-rewriting path in microloop, so it is parked, not queued
- **Better, cheaper levers** are at the end of this document


## The design (unchanged from the parking note)

**What counts as superseded:**
- A `read-file` result whose path is read again later, or whose file is changed afterwards by an `edit-file` or `write-file` of that path
- A build or test log: a later run of the same command string replaces the earlier output
- A `fetch-url` result when the same URL is fetched again
- The newest result of each kind always stays verbatim, and so does anything in the recent tail

**When:** the moment the superseding result is appended; nothing is rewritten before then.

**What the model sees instead:** a one-line stub in the same tool-result slot, so call and result pairing stays intact, e.g. `[superseded by a later call: read-file $/x.rs (800 lines, 31 KB) --- read it again if you need it]`. The conversation record keeps the full text; only the request the model receives is rewritten.

**Who builds it:** microloop's request assembly (a micl change). The harness cannot do it for the claude core. The harness already has `conversation::reread::stub`, which returns a stub for an identical re-read instead of the text; that covers the narrowest case with no cache cost, because the stub is what is appended, not a rewrite of an earlier message.


## The cost model

Prices, relative to an uncached input token, are micl's: cache read 0.1, 1-hour cache write 2, output 5. A 5-minute write (1.25) would make rewrites cheaper than shown.

A result of `S` tokens is superseded by a later result. Let `L` be the tokens that follow the stale result up to and including the superseding one (so `L` is at least the size of the superseding result), and `m` the model calls left after the superseding result arrives, in the same stretch of context (a compaction ends the stretch).

- **The rewrite:** the next call finds the prefix changed at the stale result, so the prefix before it is read at 0.1, and everything after it is written again at 2, where it would have been read at 0.1. That is an extra `1.9 L`
- **The saving:** the stale result is no longer read on each of the `m` calls: `0.1 S` each
- **Net per rewrite:** `0.1 S m - 1.9 L`
- **Break-even:** `m > 19 L / S`

| L / S | calls left to break even | what it looks like                                                        |
| ----: | -----------------------: | ------------------------------------------------------------------------- |
|   1.0 |                       19 | the superseding result follows at once (a re-read straight after an edit) |
|   1.5 |                       29 | the median of the sample below                                            |
|   2.0 |                       38 | one or two calls between the two                                          |
|   3.0 |                       57 | a few calls between them, or a bigger superseding result                  |

A typical 40-call turn has about 20 calls left when a superseding result arrives mid-turn, so only `L / S` of about 1 pays, and the stale result has to be large. Example: a 4k-token file read at call 8 and re-read at call 12 with 5k tokens between: `0.1 * 4k * 28 - 1.9 * 5k = 11.2k - 9.5k`, a net of 1.7k against a turn of about 400k to 500k weighted.

**Compaction already does the job it would do at a boundary.** A compaction replaces the whole context with a summary of 3k to 10k tokens (micl: 34 of 40 compactions since 2.5.0 mid-turn, a median of 118k down to 6k). Stubbing superseded results "at a compaction" saves nothing the summary does not; and stubbing before the compaction request would break the cache for the very call that has to read everything. So the idea only has room between compactions, in a context under about 118k.


## What the numbers say

**micl's figures** (`docs/token-measure-2026-11-19.md`):
- Mail turns are 81% of prompt tokens, mostly cache reads at 0.1
- The heaviest agents (macs, isos, miha, mitb, mitp) run 35 to 49 calls a turn from a first call of 29k to 44k, with an average prompt per call of 57k to 63k and a prefix of 9k to 12k
- A cold start (about a third of the mail turns, estimated) already rewrites the whole prefix whatever the design

**A measurement of superseded results**, from this microspace's own conversation record (`.microspace/convos/.../segments`, which holds every result in full), turns from 2026-11-12 with five or more calls:
- Method: each result is a candidate if a later `read-file` of the same path, a later `edit-file` or `write-file` of it, a later identical `cargo`, `nextest`, `git` or `markdown-tools` command, or a later fetch of the same URL follows. Tokens are characters over 3.5. The prompt per call starts at 30k and grows with the record, and a compaction at 118k resets it to 15k and ends the stretch, which approximates the measured behaviour. A throwaway script in the agent's temp directory, not kept
- It is one agent's conversation, on the claude core, and a model of the cache, not billing; the sample runs longer than the others (a median of 35 calls and a p90 of 108)

| Measure                                                           | Value              |
| ----------------------------------------------------------------- | ------------------ |
| Turns of five or more calls                                       | 131                |
| Tool-result tokens per turn, median and p90                       | 12k and 55k        |
| Superseded result tokens per turn, median, mean and p90           | 0.4k, 5.9k and 14k |
| Share of all result tokens that are later superseded              | 25%                |
| Superseded results of 500 tokens or more, size median and p90     | 1.6k and 4.6k      |
| `L / S` median                                                    | 1.5                |
| Weighted cost of a turn, mean (reads, writes and output as above) | about 380k         |

**What stubbing would have netted**, as a share of all those turns' weighted cost:

| Policy                                                     | Rewrites |   Net |
| ---------------------------------------------------------- | -------: | ----: |
| Every superseded result of 1.5k or more                    |      172 | -2.8% |
| Every superseded result of 3k or more                      |       68 | -1.4% |
| Every superseded result of 500 tokens or more              |      327 | -4.3% |
| `S` of 1.5k or more and `L` at most twice `S`              |       94 | +2.2% |
| `S` of 3k or more and `L` at most `S`                      |       25 | +1.1% |
| Oracle: only the rewrites that pay, knowing `m` in advance |      173 | +2.8% |

- The positive rows need the harness to know that few tokens have followed the stale result, which it does, and that many calls remain, which it does not; the sample's gain comes mostly from a few rewrites with 80 or more calls left, in turns far longer than the usual 40. On shorter turns the same policy would net less
- So **the upper bound is about 3%, and a policy that does not know the future gets 1% to 2%**, before the cost of building it, and only on the micro core


## Where it would pay

- **At a cold start, for free.** When the cache has expired (the gap since the last call is over its lifetime), the next request rewrites the whole prefix anyway, so stubbing the superseded results in the carried history adds no cache cost and saves `2 S` of write and `0.1 S` per call. In the sample, a turn begins with a median of 2.1k superseded tokens in a context of 58k (4%; p90 13k), so about `6 S` of 12k, about 3% of that turn, on the third of turns that start cold: about 1% overall. The harness knows the gap, so this is the safe form. It is micro core only
- **A very large result, superseded at once, with many calls left.** The two measured rows with `S` over 5k and `L` under 4k, and 85 or more calls left, are the whole of the top of the table. A rule that fires only when `S` is 3k or more and `L` is at most `S` is the narrow policy above (+1.1%)
- **Not at a compaction boundary**, as above
- **Not for the claude core**, at any size


## Recommendation and the cheaper levers

**Do not build part B.** If it is wanted later, build only the two safe forms: the cold-start stub and the "`L` at most `S`, `S` of 3k or more" rule, both in microloop, behind a setting, with the compacted records and a new count of rewrites to prove the saving before it is on by default.

**Levers that avoid the cache cost altogether** (a result never written is not rewritten):
- **Keep large results out of the context.** A quarter of the result tokens in the sample were later superseded; a `filter`, `head` or `tail` on a build, a `limit` on a read, and `grep` before `read-file` stop them at the source, at no cache penalty. The user-level guidance already says this; it is the habit to hold to, and the rule that "a file read is not repeated" is already enforced for identical re-reads by the stub
- **Lower the compaction threshold** for agents with long turns (micl's suggestion): at 100k it caps `m` and the per-call prompt together; the claude core's lowest effective window is 100k, the micro core's is whatever is configured
- **Shrink the prefix:** 9k to 12k tokens are re-read on every call of every agent, a third of the median first-call context; trimming it saves on every call of every turn, with no rewrite
