# Desktop shell integration contracts

## Open a benchmark run

When navigation resolves a route with `context.runId`, the shell first selects the Results lane and then dispatches a browser `CustomEvent` named `mapio-open-run` on `window`. Its `detail` is `{ runId: string }` and the ID is opaque; consumers must preserve it exactly and select that exact native run. The event is sent on the next task turn so the Results view has time to mount.

The Results/run-library consumer is expected to listen for this event, load/select the matching run, and show a visible error if the ID is missing or cannot be loaded. The current shell only exposes the event contract; until a run-library consumer is connected, a `runId` route opens Results without selecting a run. Do not report that route as a completed run-open feature before the consumer and native run data are wired.

## Disk replay result

`api.diskHistory(t)` returns a `DiskHistoryResult`:

- `unsupported` includes a reason and must be shown separately from an empty result.
- `available` includes samples, a source label, and available/unavailable metric names. Zero samples means the query succeeded but that time window contains no disk data.
- A rejected query is an error and must remain visible; it must not be converted to an empty list.
