// Tauri includes every Cargo binary. Give it a private staging tree containing only the GUI.
import { cpSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { resolve, join } from "node:path";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../", import.meta.url));
const format = process.argv[2];
if (format !== (process.platform === "win32" ? "nsis" : "deb")) throw Error("Unexpected package format");
if (!process.env.CARGO_TARGET_DIR || !process.env.CARGO_ENCODED_RUSTFLAGS) throw Error("Use the platform package script");
process.chdir(root);
execFileSync(process.platform === "win32" ? "npm.cmd" : "npm", ["run", "build"], {
  stdio: "inherit", shell: process.platform === "win32",
});
const stage = mkdtempSync(resolve("build-out/desktop-"));
const backend = join(stage, "src-tauri");
mkdirSync(backend);
for (const item of ["dist", "package.json", "LICENSE", "LICENSE-LGPL-2.1.txt", "THIRD_PARTY_NOTICES.md", "DEPENDENCY-LICENSES.txt",
  "packaging", ... (format === "nsis" ? ["build-out/mapio-bench.exe"] :
    ["build-out/mapio-collector", "build-out/mapio-bench", "build-out/mapio_collector.bpf.o"])]) {
  cpSync(item, join(stage, item), { recursive: true });
}
for (const item of ["Cargo.lock", "build.rs", "src", "capabilities", "icons", "windows", "EULA.txt",
  "mapio.manifest", "tauri.conf.json", "tauri.windows.conf.json", "tauri.linux.conf.json"]) {
  cpSync(join("src-tauri", item), join(backend, item), {
    recursive: true, filter: path => resolve(path) !== resolve("src-tauri/src/bin"),
  });
}
const manifest = readFileSync("src-tauri/Cargo.toml", "utf8");
const start = manifest.indexOf('[[bin]]');
const end = manifest.indexOf('[features]');
if (start < 0 || end <= start) throw Error("Unexpected Cargo manifest layout");
writeFileSync(join(backend, "Cargo.toml"), manifest.slice(0, start) +
  '[[bin]]\nname = "mapio"\npath = "src/main.rs"\nrequired-features = ["gui"]\n\n' + manifest.slice(end));
execFileSync(process.execPath, [resolve("node_modules/@tauri-apps/cli/tauri.js"), "build",
  "--config", JSON.stringify({ build: { beforeBuildCommand: null } }), "--bundles", format, "--ci", "--", "--locked"],
{ cwd: stage, stdio: "inherit" });
