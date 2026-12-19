import { readdirSync } from "node:fs";
import { spawnSync } from "node:child_process";

const files = readdirSync("scripts/checks").filter(name => name.endsWith(".test.mjs")).sort();
if (!files.length) throw new Error("No frontend tests discovered");
const result = spawnSync(process.execPath, [
  "--import", "./scripts/checks/tsResolve.mjs", "--test", ...files.map(name => "scripts/checks/" + name),
], { stdio: "inherit" });
if (result.error) throw result.error;
process.exitCode = result.status ?? 1;
