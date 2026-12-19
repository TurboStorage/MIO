// The live chart set for one disk, as one mountable unit: BenchDetail mounts <LiveCharts n={d.n} />. It re-renders
// once a second from the bench record (bench.ts subscribeBench) and hands the same rows to every chart. The system
// frames (CPU split and per-process I/O, sysFeed.ts) feed the CPU and process charts.
import { useEffect, useState } from "react";
import { benchFor, subscribeBench, type Sample } from "../../../bench";
import LoadSpace3D from "./LoadSpace3D";
import LatencyRidge3D from "./LatencyRidge3D";
import SizeTimeHeat from "./SizeTimeHeat";
import RwStream from "./RwStream";
import CorrelationMatrix, { QdSizeMatrix } from "./MatrixViews";
import CpuCostTrail from "./CpuCostTrail";
import WhoLoads from "./WhoLoads";
import SparkGrid from "./SparkGrid";
import Splom from "./Splom";
import { useSysFrames } from "./sysFeed";

const EMPTY: Sample[] = [];

export default function LiveCharts({ n }: { n: number }) {
  const [version, setVersion] = useState(0);
  useEffect(() => subscribeBench(() => setVersion((v) => v + 1)), []);
  const rows = benchFor(n)?.rows ?? EMPTY;
  const frames = useSysFrames();
  return (
    <div className="live-charts">
      {/* Row 1: the drive's shape in 3D. Row 2: read/write stream on the shared time axis. Row 3: where bytes and
          queue depth sit by request size. Row 4: cross-metric correlation. Row 5: CPU cost of I/O and who loads the
          drive. Row 6: every signal as a small multiple with one cursor. Row 7: the scatterplot matrix that links
          the selection to every chart above. */}
      <div className="lc-cell"><LoadSpace3D rows={rows} version={version} /></div>
      <div className="lc-cell"><LatencyRidge3D rows={rows} version={version} /></div>
      <div className="lc-cell lc-wide"><RwStream rows={rows} version={version} /></div>
      <div className="lc-cell"><SizeTimeHeat rows={rows} version={version} /></div>
      <div className="lc-cell"><QdSizeMatrix rows={rows} version={version} /></div>
      <div className="lc-cell lc-wide"><CorrelationMatrix rows={rows} version={version} /></div>
      <div className="lc-cell"><CpuCostTrail rows={rows} frames={frames} version={version} /></div>
      <div className="lc-cell"><WhoLoads rows={rows} frames={frames} version={version} /></div>
      <div className="lc-cell lc-wide"><SparkGrid rows={rows} frames={frames} version={version} /></div>
      <div className="lc-cell lc-wide"><Splom rows={rows} frames={frames} version={version} /></div>
    </div>
  );
}
