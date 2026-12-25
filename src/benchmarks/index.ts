// Registry of built-in benchmarks. Each benchmark is its own module under <lane>/<id>.ts and exports `benchmark`.
// To add one: create the file, import it here, add it to the lane's list. Order here is the order in the picker.
import { consumerWorkloads } from "./consumer/workloads";
import { LANES, type Benchmark, type Lane } from "./kit";

import { benchmark as cdmReadWrite } from "./consumer/cdm-read-write";
import { benchmark as cdmMix } from "./consumer/cdm-mix";
import { benchmark as quickCheck } from "./consumer/quick-check";
import { benchmark as llmLoadCold } from "./consumer/llm-load-cold";

import { benchmark as writeToReadRecovery } from "./prosumer/write-to-read-recovery";
import { benchmark as idleRecovery } from "./prosumer/idle-recovery";
import { benchmark as databasePatterns } from "./prosumer/database-patterns";
import { benchmark as aiCheckpointSmall } from "./prosumer/ai-checkpoint-small";
import { benchmark as loaderComparison } from "./prosumer/loader-comparison";
import { benchmark as kvCacheSpill } from "./prosumer/kv-cache-spill";
import { benchmark as moeStreaming } from "./prosumer/moe-streaming";
import { benchmark as iometer4k } from "./prosumer/iometer-4k-sweep";
import { benchmark as iometer128k } from "./prosumer/iometer-128k-sweep";
import { benchmark as fioRandrw } from "./prosumer/fio-randrw-70-30";
import { benchmark as jesd219Enterprise } from "./prosumer/jesd219-enterprise";
import { benchmark as poissonOfferedLoad } from "./prosumer/poisson-offered-load";
import { benchmark as ssdiqZipfWrite } from "./prosumer/ssdiq-zipf-write";
import { benchmark as sqliteWalDurability } from "./prosumer/sqlite-wal-durability";
import { benchmark as localityResponseFingerprint } from "./prosumer/locality-response-fingerprint";
import { benchmark as fullnessSweep } from "./prosumer/fullness-sweep";
import { benchmark as qd1DuringFill } from "./prosumer/qd1-during-fill";
import { benchmark as freshVsUsed } from "./prosumer/fresh-vs-used";
import { benchmark as driveMapStandard } from "./prosumer/drive-map-standard";
import { benchmark as driveMapFine } from "./prosumer/drive-map-fine";

import { benchmark as tailLatency } from "./enterprise/tail-latency";
import { benchmark as steadyStateRandomWrite } from "./enterprise/steady-state-random-write";
import { benchmark as swordfishMixed } from "./enterprise/swordfish-mixed";
import { benchmark as vectorDbDiskann } from "./enterprise/vector-db-diskann";
import { benchmark as mlperfCheckpoint8b } from "./enterprise/mlperf-checkpoint-8b";
import { benchmark as tomCheckpointPilot } from "./enterprise/tom-checkpoint-pilot";
import { benchmark as tomCheckpoint8b } from "./enterprise/tom-checkpoint-8b";
import { benchmark as tomCheckpoint70b } from "./enterprise/tom-checkpoint-70b";
import { benchmark as mlperfKvCache } from "./enterprise/mlperf-kv-cache";
import { benchmark as mlperfTrainingReads } from "./enterprise/mlperf-training-reads";

import { benchmark as empty } from "./custom/empty";
import { PTS_BENCHMARKS } from "./pts-standard";

export { LANES };
export type { Benchmark, Lane };

export const BENCHMARKS: Benchmark[] = [
  cdmReadWrite, cdmMix, quickCheck, llmLoadCold, ...consumerWorkloads,
  tailLatency, steadyStateRandomWrite, ...PTS_BENCHMARKS, swordfishMixed, vectorDbDiskann, mlperfCheckpoint8b, tomCheckpointPilot, tomCheckpoint8b, tomCheckpoint70b, mlperfKvCache, mlperfTrainingReads,
  writeToReadRecovery, idleRecovery, databasePatterns, aiCheckpointSmall, loaderComparison, kvCacheSpill, moeStreaming, iometer4k, iometer128k, fioRandrw, jesd219Enterprise, poissonOfferedLoad, ssdiqZipfWrite, sqliteWalDurability, localityResponseFingerprint, fullnessSweep, qd1DuringFill, freshVsUsed, driveMapStandard, driveMapFine,
  empty,
];

/** Flat list for code that indexes profiles (the picker keeps this order). */
export const BUILTIN: Benchmark[] = BENCHMARKS;

export const byLane = (lane: Lane): Benchmark[] => BENCHMARKS.filter((b) => b.lane === lane);

const ids = new Set<string>();
for (const b of BENCHMARKS) {
  if (ids.has(b.id)) throw new Error(`duplicate benchmark id ${b.id}`);
  ids.add(b.id);
}
