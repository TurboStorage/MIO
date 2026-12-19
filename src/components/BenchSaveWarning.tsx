import { useBenchmark } from "../BenchmarkContext";

/** A desktop notification can be missed, so keep the storage failure in the app. */
export default function BenchSaveWarning() {
  const { benchSaveErrors, dismissBenchSaveErrors } = useBenchmark();
  if (!benchSaveErrors.messages.length) return null;
  return (
    <div className="notice-bar bench-save-warning" role="alert">
      <div className="bench-save-details" tabIndex={0} aria-label="Benchmark save error details">
        <span>Benchmark history could not be saved. A run shown in this session may not be durable. Check saved runs after fixing the problem; recovery from a run journal may be possible.</span>
        <ul>{benchSaveErrors.messages.map((message) => <li key={message}>{message}</li>)}</ul>
        {benchSaveErrors.more && <span>Additional save errors occurred; not all details are shown.</span>}
      </div>
      <button className="btn ghost" onClick={dismissBenchSaveErrors}>Dismiss</button>
    </div>
  );
}
