// Content sniffing and dispatch for importFile().
import type { ImportedRun } from "../charts/contracts";
import { parseSsdIq, parseDlio, parseVdbench, parsePcmark } from "./apps";
import { parseCdm } from "./cdm";
import { parseDbBench } from "./dbbench";
import { parseDiskspdText, parseDiskspdXml } from "./diskspd";
import { parseElbencho } from "./elbencho";
import { parseFio } from "./fio";
import { parseIoping } from "./ioping";
import { parseIometer } from "./iometer";
import { parseIor, parseMdtest } from "./ior";
import { parseSpdkPerf } from "./spdk";
import { parseIoUring, parseXnvmePerf } from "./uring";
import { parseAiSuiteExport } from "./aiSuite";
import { parseNormalizedRun } from "./normalizedRun";
import { parseMapio } from "./mapio";

export type Sniffed =
  | "mapio"
  | "fio" | "diskspd-xml" | "diskspd-text" | "iometer" | "crystaldiskmark" | "ioping" | "elbencho" | "ior" | "mdtest"
  | "db_bench" | "spdk-perf" | "fio-t-io_uring" | "xnvme" | "ssd-iq" | "dlio" | "vdbench" | "pcmark" | "ai-benchmark-suite" | "normalized-run";

/** Which tool's output this text looks like, or null. */
export function sniff(name: string, textIn: string): Sniffed | null {
  const text = textIn.replace(/^\ufeff/, "");
  const head = text.slice(0, 20000);
  const t = text.trimStart();
  if (t.startsWith("{") || t.startsWith("[")) {
    if (/"mapio_schema"\s*:\s*"normalized-run"/.test(head)) return "normalized-run";
    if (/"schema_version"\s*:/.test(head) && /"format_version"\s*:/.test(head) && /"results"\s*:/.test(text)) return "mapio";
    if (/"schema_version"\s*:/.test(head) && /"suite_version"\s*:/.test(head) && /"metrics"\s*:\s*\[/.test(head)) return "ai-benchmark-suite";
    if (/"fio version"/.test(head)) return "fio";
    if (/"train_throughput_mean_samples_per_second"/.test(text)) return "dlio";
    if (/"Version"\s*:\s*"IOR/.test(head) || /"bwMiB"|"access"\s*:\s*"(?:write|read)"/.test(head)) return "ior";
    if (/"stat"\s*:|"request"\s*:|"ioping/i.test(head) && !/"iops \[/i.test(head)) return "ioping";
    if (/IOPS \[(?:first|last)\]|"operation"\s*:|"phase(?:_type)?"\s*:/i.test(head)) return "elbencho";
    return null;
  }
  if (/^<\?xml|^<Results>|^<result/i.test(t)) {
    if (/<Results>/.test(head) && /<(?:Tool|Profile|TimeSpan)>/.test(head)) return "diskspd-xml";
    if (/pcmark|3dmark|futuremark/i.test(head) || /<(?:storage|bandwidth|score)/i.test(head)) return "pcmark";
    return null;
  }
  if (/^'Test Type|^'Version/m.test(head) && /^'Results/m.test(text)) return "iometer";
  if (/CrystalDiskMark/i.test(head) || /\(\s*Q=\s*\d+\s*,\s*T=\s*\d+\)\s*:\s*[\d.]+\s*MB\/s/.test(head)) return "crystaldiskmark";
  if (/Command Line:/.test(head) && /Results for timespan/.test(text)) return "diskspd-text";
  if (/^OPERATION\s+RESULT TYPE\s+FIRST DONE/m.test(head)) return "elbencho";
  if (/ioping statistics|\brequest=\d+ time=/.test(text)) return "ioping";
  if (/IOPS \[(?:first|last)\]/i.test(head.split(/\r?\n/, 1)[0] ?? "")) return "elbencho";
  if (/^IOR-|\bIOR-\d/m.test(head) && /bw\(MiB\/s\)/.test(text)) return "ior";
  if (/mdtest-/.test(head) && /SUMMARY rate/.test(text)) return "mdtest";
  if (/micros\/op\s+\d+\s*ops\/sec/.test(text)) return "db_bench";
  if (/Device Information\s*:/.test(text) || /\bfrom core\s+\d+:\s+[\d.]+\s+[\d.]+/.test(text)) return "spdk-perf";
  if (/\bIOPS=[\d.]+\s*[kKM]?,\s*BW=/.test(text) || /submitter=\d+, tid=/.test(text)) return "fio-t-io_uring";
  if (/xnvmeperf|xnvme perf run|Time,IOPS,MiB\/s/i.test(text)) return "xnvme";
  if (/\bMIOPS\b/.test(text)) return "ssd-iq";
  if (/Vdbench distribution|\bavg_\d+-\d+\b/.test(text)) return "vdbench";
  if (/pcmark|3dmark/i.test(name)) return "pcmark";
  return null;
}

export function parseApps(name: string, text: string): ImportedRun {
  const kind = sniff(name, text);
  if (!kind) {
    throw new Error(
      `${name}: format not recognised. Supported: MapIO CLI JSON (schema 3, format 2), normalized AI suite JSON v1, fio JSON/JSON+, DiskSpd XML or text, Iometer CSV, CrystalDiskMark text, t/io_uring, ioping (text, -J), elbencho (CSV, JSON), IOR (text, JSON), mdtest, db_bench, SPDK perf, xnvmeperf, SSD-iq iob summary, DLIO summary.json, Vdbench summary/flatfile, PCMark 10 / 3DMark Result.xml.`,
    );
  }
  switch (kind) {
    case "mapio": return parseMapio(text, name);
    case "ai-benchmark-suite": return parseAiSuiteExport(text, name);
    case "normalized-run": return parseNormalizedRun(text, name);
    case "fio": return parseFio(text, name);
    case "diskspd-xml": return parseDiskspdXml(text, name);
    case "diskspd-text": return parseDiskspdText(text, name);
    case "iometer": return parseIometer(text, name);
    case "crystaldiskmark": return parseCdm(text, name);
    case "ioping": return parseIoping(text, name);
    case "elbencho": return parseElbencho(text, name);
    case "ior": return parseIor(text, name);
    case "mdtest": return parseMdtest(text, name);
    case "db_bench": return parseDbBench(text, name);
    case "spdk-perf": return parseSpdkPerf(text, name);
    case "fio-t-io_uring": return parseIoUring(text, name);
    case "xnvme": return parseXnvmePerf(text, name);
    case "ssd-iq": return parseSsdIq(text, name);
    case "dlio": return parseDlio(text, name);
    case "vdbench": return parseVdbench(text, name);
    case "pcmark": return parsePcmark(text, name);
  }
}
