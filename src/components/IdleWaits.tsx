import type { IdleWait } from "../types";
import { WAIT_ENDED } from "../idleWaits";
import "./IdleWaits.css";


/** The waits for a quiet drive after an erase or TRIM: how long each took, how it ended and why the run went on. */
export default function IdleWaits({ waits }: { waits: (IdleWait | null | undefined)[] }) {
  const list = waits.filter((w): w is IdleWait => !!w);
  if (!list.length) return null;
  return (
    <table className="bn-table idle-waits">
      <caption>Waits for a quiet drive</caption>
      <thead><tr><th>After</th><th>Waited</th><th>The drive</th><th>Why the wait ended</th></tr></thead>
      <tbody>
        {list.map((w, i) => (
          <tr key={i}>
            <td>{w.after}</td>
            <td>{w.waited_s} s</td>
            <td>{WAIT_ENDED[w.outcome] ?? w.outcome}</td>
            <td style={{ whiteSpace: "normal" }}>{w.reason}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}
