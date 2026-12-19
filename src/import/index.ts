// Importers for other tools' results. importFile() picks the parser by content (the file name is only a tie-breaker).
// Every parser is pure (no DOM), takes the file text and name, and returns an ImportedRun or throws a clear Error.
import type { ImportedRun } from "../charts/contracts";
import { parseApps } from "./detect";
export { parseNormalizedRun } from "./normalizedRun";
export { IMPORT_TOOLS } from "./common";
export type { ImportTool } from "./common";
export { sniff } from "./detect";
export { parseFio } from "./fio";
export { parseDiskspdXml, parseDiskspdText } from "./diskspd";
export { parseIometer } from "./iometer";
export { parseAiSuiteExport } from "./aiSuite";

export function importFile(name: string, text: string): ImportedRun {
  return parseApps(name, text);
}
