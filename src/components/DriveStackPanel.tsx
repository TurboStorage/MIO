import { useEffect, useState } from "react";
import { api } from "../api";
import { NOT_IN_FILTER_LIST, stackRows } from "../driveWays";
import type { DriveStack } from "../types";

/**
 * Driver, filters, host memory and links of one drive. Read when the panel opens or shows another drive, never on a timer.
 * `target` is the disk number on Windows and the /dev name on Linux; `model` and `serial` name the drive listed there,
 * and another drive found there is refused.
 */
export function DriveStackPanel({ target, model, serial }: { target: string; model: string; serial: string }) {
  const [answer, setAnswer] = useState<{ key: string; stack?: DriveStack; error?: string }>();
  const key = `${target}|${model}|${serial}`;
  useEffect(() => {
    let live = true;
    api
      .driveStack(target, model, serial)
      .then((stack) => live && setAnswer({ key, stack }))
      .catch((e: unknown) => live && setAnswer({ key, error: String(e) }));
    return () => {
      live = false;
    };
  }, [target, model, serial, key]);
  const shown = answer?.key === key ? answer : undefined;
  return (
    <section className="dk-box run-manifest" aria-label="Driver, filters and links">
      <div className="dk-sub">Driver, filters and links</div>
      {shown?.stack ? (
        <>
          <table>
            <tbody>
              {stackRows(shown.stack).map(([name, value]) => (
                <tr key={name}>
                  <th scope="row">{name}</th>
                  <td>{value}</td>
                </tr>
              ))}
            </tbody>
          </table>
          {shown.stack.old_because && <div className="dim small" style={{ marginTop: "var(--sp-2)" }}>{shown.stack.old_because}</div>}
          <div className="dim small" style={{ marginTop: "var(--sp-2)" }}>{NOT_IN_FILTER_LIST}</div>
        </>
      ) : (
        <div className="dim">{shown?.error ? `Not reported: ${shown.error}` : "Reading…"}</div>
      )}
    </section>
  );
}
