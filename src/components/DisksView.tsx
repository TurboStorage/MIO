import { useEffect, useState } from "react";
import { useTabList } from "../useTabList";
import { api, type BlockDisk, type PhysicalDiskInfo } from "../api";
import type { DiskFrame, DriveTick, FeedEv } from "../types";
import { FormatMarkersBar } from "./SectorSizePanel";
import { useDiskFrameAge } from "../useFrameAge";
import { normDrive } from "../drivePick";
import { pickTarget } from "../diskTarget";
export { diskKey, pickTarget } from "../diskTarget";
import { DriveProbe } from "./ProbeView";
import DriveProfilePanel from "./DriveProfilePanel";
import { bareBlockProbes, diskProbeArgs } from "../probe";
import { DiskDetail, VolHistMap, useVolumes, VolumeDetail, LetterlessDisks, AllDisksDetail, BlockDiskList } from "./disks/shared";

/**
 * Disks: what actually reaches each physical disk (kernel disk-request events).
 * A rail of disks on the left; the chosen disk fills the rest: a stat grid (every number in one place),
 * four labelled time charts, latency and request-size histograms, and who is hitting the disk.
 * Nothing slides or spins; numbers and plots update once a second in place.
 */

export default function DisksView({
  disks,
  replay,
  subscribeTicks,
  subscribeFeed,
  volHist,
  drive,
  onSelectDrive,
  onUseInBenchmark,
}: {
  disks: DiskFrame[];
  replay?: number | null;
  subscribeTicks: (cb: (t: [number, DriveTick[]][]) => void) => () => void;
  subscribeFeed?: (cb: (evs: FeedEv[]) => void) => () => void;
  volHist?: VolHistMap;
  drive: string | null;
  onSelectDrive?: (d: string) => void;
  onUseInBenchmark?: (target: string) => void;
}) {
  const liveVols = useVolumes(disks, subscribeTicks, volHist);
  const vols = replay == null ? liveVols : [];
  // Age of the newest live frame, for the meters' stale state. Not judged in a replay, which shows the past on purpose.
  const ageMs = useDiskFrameAge(disks, replay == null);
  const [blocks, setBlocks] = useState<BlockDisk[]>([]);
  // Without live drive data (no administrator rights) every drive arrives as a volume; this list tells the real ones.
  const [physical, setPhysical] = useState<PhysicalDiskInfo[]>([]);
  const [subView, setSubView] = useState<"telemetry" | "probe" | "profile">("telemetry");
  const [lone, setLone] = useState<number | null>(null);
  useEffect(() => {
    if (disks.length) return;
    let live = true;
    api
      .blockDisks()
      .then((b) => {
        if (live) setBlocks(b);
      })
      .catch(() => {});
    api
      .physicalDisks()
      .then((list) => {
        if (live) setPhysical(list);
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [disks.length]);
  const subTabs = ["telemetry", "probe", "profile"] as const;
  const subTabList = useTabList({ count: subTabs.length, selected: subTabs.indexOf(subView), onSelect: (i) => setSubView(subTabs[i]) });

  if (!disks.length && !vols.length) {
    // Linux: no disk frames, so the whole disks from /sys/block are the rows.
    if (bareBlockProbes(disks, blocks).length) return <BlockDiskList blocks={blocks} />;
    return (
      <div className="dk-empty">
        <p>Waiting for drive activity…</p>
        <p className="dim">Drive-level data needs MapIO running as administrator.</p>
      </div>
    );
  }
  const showAll = (!drive || drive === "ALL") && lone == null && disks.length > 0;
  const replayVolumeSelected = replay != null && !!drive && drive !== "ALL" &&
    liveVols.some((v) => normDrive(v.info.d) === normDrive(drive)) &&
    !disks.some((d) => d.letters.some((l) => normDrive(l) === normDrive(drive)));
  const t = showAll ? {} : pickTarget(disks, vols, drive);
  const d = replayVolumeSelected ? undefined : lone != null ? disks.find((x) => x.n === lone) ?? t.disk : t.disk;
  const vol = lone != null || !t.vol ? undefined : vols.find((item) => normDrive(item.info.d) === normDrive(t.vol!.info.d));
  const behind = vol && !disks.length ? physical.find((p) => p.letters.some((l) => normDrive(l) === normDrive(vol.info.d))) : undefined;
  const profileTarget = vol ? vol.info.d : d?.letters[0] ?? "";
  return (
    <div className="dk-view solo" role="region" aria-label="Drives">
      <div className="dk-main">
        <FormatMarkersBar />
        {replay != null && <div className="dk-replay">Replaying {new Date(replay).toLocaleTimeString()}: the 2 minutes before it. Health, file names, and virtual volume activity are only shown live.</div>}
        <LetterlessDisks disks={disks} sel={lone} onSel={(n) => setLone((cur) => (cur === n ? null : n))} />
        {!showAll && (
          <div className="seg" role="tablist" aria-label="Drive views" style={{ alignSelf: "flex-start" }}>
            <button role="tab" {...subTabList.tab(0)} aria-selected={subView === "telemetry"} className={subView === "telemetry" ? "on" : ""} onClick={() => setSubView("telemetry")}>Telemetry</button>
            <button role="tab" {...subTabList.tab(1)} aria-selected={subView === "probe"} className={subView === "probe" ? "on" : ""} onClick={() => setSubView("probe")}>Probe</button>
            <button role="tab" {...subTabList.tab(2)} aria-selected={subView === "profile"} className={subView === "profile" ? "on" : ""} onClick={() => setSubView("profile")}>Drive profile</button>
          </div>
        )}
        {replayVolumeSelected ? (
          <div className="dk-empty"><p>{drive} virtual volume activity is live-only.</p><p className="dim">Select All Drives or a physical drive to inspect the replay.</p></div>
        ) : showAll ? (
          <AllDisksDetail disks={disks} replay={replay} onPick={onSelectDrive} ageMs={ageMs} />
        ) : subView === "profile" ? (
          profileTarget ? <DriveProfilePanel target={profileTarget} active /> : <div className="dk-empty static">Drive profile needs a mounted volume. This disk has no drive letter.</div>
        ) : subView === "probe" ? (
          vol ? <DriveProbe target={vol.info.d} /> : d ? <DriveProbe target={diskProbeArgs(d).target} disk={diskProbeArgs(d).disk} /> : null
        ) : vol ? (
          <VolumeDetail v={vol} disk={behind} subscribeFeed={subscribeFeed} />
        ) : d ? (
          <DiskDetail key={d.n} d={d} allDisks={disks} onUseInBenchmark={onUseInBenchmark} ageMs={ageMs} />
        ) : null}
      </div>
    </div>
  );
}
