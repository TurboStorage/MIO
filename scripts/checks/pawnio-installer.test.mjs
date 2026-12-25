// Checks the optional PawnIO checkbox in the Windows NSIS installer: the page exists, it is unchecked by
// default, ticking it downloads the pinned PawnIO setup from its official release, checks SHA-256 and the
// namazso signature before anything runs, then runs it silently. The PawnIO driver installer is not bundled. Static
// checks only; the installer is never built or run here.
import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "../..");
const read = (rel) => readFileSync(resolve(root, rel), "utf8");

const winConf = JSON.parse(read("src-tauri/tauri.windows.conf.json"));
const hooks = read("src-tauri/windows/hooks.nsh");
const download = read("src-tauri/windows/pawnio-download.ps1");
const buildScript = read("packaging/windows/build-installer.ps1");
const pawnioRs = read("src-tauri/src/pawnio_ram.rs");

test("the Windows bundle config points at the NSIS hooks file, which exists", () => {
  const hooksPath = winConf.bundle?.windows?.nsis?.installerHooks;
  assert.equal(hooksPath, "windows/hooks.nsh");
  assert.ok(existsSync(resolve(root, "src-tauri", hooksPath)), `missing ${hooksPath}`);
});

test("Windows release CLI links its runtime without applying static CRT to the desktop", () => {
  assert.match(buildScript, /target-feature=\+crt-static[\s\S]*?cargo build --locked --release --bin mapio-bench[\s\S]*?finally\s*\{\s*\$env:CARGO_ENCODED_RUSTFLAGS = \$desktopFlags/);
});

test("legacy cleanup is limited to the registered install and two old root binaries", () => {
  const hook = hooks.match(/!macro NSIS_HOOK_PREINSTALL\r?\n([\s\S]*?)!macroend/)?.[1];
  assert.ok(hook);
  assert.match(hook, /ReadRegStr \$0 SHCTX "\$\{MANUPRODUCTKEY\}" ""[\s\S]*?\$0 == \$INSTDIR/);
  assert.deepEqual([...hook.matchAll(/^\s*Delete (.*)$/gm)].map(([, path]) => path), [
    '"$INSTDIR\\mapio-bench.exe"', '"$INSTDIR\\mapio-collector.exe"',
  ]);
  assert.match(hook, /SetErrorLevel 2\s+Abort/);
});

test("the license and installer agree that PawnIO is optional and separate", () => {
  const license = read("src-tauri/EULA.txt");
  assert.match(license, /PawnIO is optional\. MapIO does not bundle the PawnIO driver/);
  assert.doesNotMatch(license, /MapIO includes PawnIO driver/);
});

test("PawnIO driver installer is not bundled: no setup resource, no File of a setup, no fetch step in the build", () => {
  assert.ok(!JSON.stringify(winConf.bundle.resources).includes("PawnIO"), "tauri.windows.conf.json must not bundle the PawnIO setup");
  assert.doesNotMatch(hooks, /File\s+"[^"]*PawnIO_setup/);
  assert.doesNotMatch(buildScript, /pawnio/i, "build-installer.ps1 must not fetch or bundle the PawnIO setup");
  assert.ok(!existsSync(resolve(root, "src-tauri/resources/PawnIO_setup.exe")), "no PawnIO setup may sit in the source tree");
});

test("the PawnIO page is a custom page after the files are installed", () => {
  assert.match(hooks, /!macro NSIS_HOOK_PREFINISHPAGE(?:(?!!macroend)[\s\S])*?\s+Page custom MapIOPawnIOPage MapIOPawnIOLeave\s+!macroend/);
  assert.match(hooks, /nsDialogs::Create/);
});

test("an update looks for the install folder where 0.1.1 wrote it, whatever maker is shown", () => {
  const macro = hooks.match(/!macro NSIS_HOOK_PREFINISHPAGE[\s\S]*?!macroend/)[0];
  assert.match(macro, /!undef MANUPRODUCTKEY[\s\S]*!undef MANUKEY[\s\S]*!define MANUKEY "Software\\eyesonflash"/);
  assert.match(macro, /!define MANUPRODUCTKEY "\$\{MANUKEY\}\\\$\{PRODUCTNAME\}"/);
});

test("the checkbox exists with the required label", () => {
  assert.match(
    hooks,
    /\$\{NSD_CreateCheckbox\}[^\n]*"Install PawnIO driver \(optional: lets MapIO read CPU and memory sensors\)"/,
  );
});

test("the checkbox defaults to unchecked: nothing sets its state on page creation", () => {
  assert.doesNotMatch(hooks, /NSD_Check\b/, "the checkbox must never be set to checked");
  assert.match(hooks, /StrCpy \$MapIOPawnIOChoice 0/);
  assert.match(hooks, /Pop \$MapIOPawnIOCheckbox\s+; Unchecked by default/);
});

test("silent and passive installs skip the page, so nothing downloads or runs unattended", () => {
  // $PassiveMode is declared by the template after the hook is included, so the hook must not use it.
  assert.doesNotMatch(hooks, /\$PassiveMode/, "the hook must not reference $PassiveMode (makensis warning 6000)");
  assert.match(hooks, /\$\{If\} \$\{Silent\}\s+Abort/);
  assert.match(hooks, /\$\{GetOptions\} \$0 "\/P" \$1\s+\$\{IfNot\} \$\{Errors\}\s+Abort/);
});

test("the LGPL-2.1 license text is bundled beside LICENSE and named in the notices", () => {
  const lgpl = "LICENSE-LGPL-2.1.txt";
  const base = JSON.parse(read("src-tauri/tauri.conf.json"));
  assert.ok(base.bundle.resources.includes(`../${lgpl}`), "tauri.conf.json must bundle it");
  assert.ok(winConf.bundle.resources.includes(`../${lgpl}`), "tauri.windows.conf.json re-lists it (its array replaces the base list)");
  assert.match(read("THIRD_PARTY_NOTICES.md"), /LICENSE-LGPL-2\.1\.txt/);
  const text = readFileSync(resolve(root, lgpl), "utf8");
  assert.match(text, /GNU LESSER GENERAL PUBLIC LICENSE\s+Version 2\.1, February 1999/);
});

test("ticking the box runs the download check script first, and only then the setup with the documented switches", () => {
  const checkAt = hooks.indexOf("pawnio-download.ps1\" -LogPath");
  const runAt = hooks.indexOf('"$INSTDIR\\pawnio\\PawnIO_setup.exe" -install -silent');
  assert.ok(checkAt > 0, "the download check must run");
  assert.ok(runAt > checkAt, "the setup may run only after the check");
  assert.match(hooks, /ExecWait 'powershell\.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "\$INSTDIR\\pawnio\\pawnio-download\.ps1"/);
  assert.match(hooks, /\$\{If\} \$0 != 0\s+[\s\S]*?Return\s+\$\{EndIf\}/, "a failed check must return without running the setup");
  // Runs from an admin-only folder under the install dir, never from a user-writable temp path.
  assert.doesNotMatch(hooks, /(ExecWait|File)[^\n]*(\$TEMP|\$PLUGINSDIR|\$LOCALAPPDATA)/);
});

test("exit codes: 0 is installed, 183 is already installed, 3010 is restart needed, anything else is reported as not installed", () => {
  assert.match(hooks, /\$\{If\} \$1 == 0/);
  assert.match(hooks, /\$\{ElseIf\} \$1 == 183/);
  assert.match(hooks, /already installed \(exit 183\)/);
  assert.match(hooks, /\$\{ElseIf\} \$1 == 3010/);
  assert.match(hooks, /installed, restart needed \(exit 3010\)/);
  assert.match(hooks, /PawnIO driver: not installed \(setup exit \$1\)/);
});

test("the check script pins PawnIO 2.2.0, the official URL and the release SHA-256", () => {
  assert.match(download, /\$PawnIOVersion = "2\.2\.0"/);
  assert.match(download, /\$PawnIOUrl = "https:\/\/github\.com\/namazso\/PawnIO\.Setup\/releases\/download\/2\.2\.0\/PawnIO_setup\.exe"/);
  assert.match(download, /\$PawnIOSha256 = "1f519a22e47187f70a1379a48ca604981c4fcf694f4e65b734aaa74a9fba3032"/);
});

test("the check script verifies SHA-256 and the namazso signature before moving the file, with a time limit", () => {
  assert.match(download, /Get-FileHash -Algorithm SHA256/);
  assert.match(download, /Get-AuthenticodeSignature/);
  assert.match(download, /O=namazso/);
  assert.match(download, /-TimeoutSec \$TimeLimitSec/);
  const hashAt = download.indexOf("Get-FileHash");
  const sigAt = download.indexOf("Get-AuthenticodeSignature");
  const moveAt = download.indexOf("Move-Item");
  assert.ok(hashAt > 0 && sigAt > hashAt && moveAt > sigAt, "hash, then signature, then move");
  assert.match(download, /exit 10[\s\S]*exit 11[\s\S]*exit 12/);
});

test("the check script's hash is the one the app verifies at run time", () => {
  const sha = download.match(/\$PawnIOSha256 = "([0-9a-f]{64})"/)?.[1];
  const appSha = pawnioRs.match(/const PAWNIO_SETUP_SHA256: &str = "([0-9a-f]{64})";/)?.[1];
  assert.ok(sha, "check script must pin a 64-hex SHA-256");
  assert.equal(sha, appSha);
});

test("uninstall does not remove the shared PawnIO driver", () => {
  assert.doesNotMatch(hooks, /NSIS_HOOK_POSTUNINSTALL/);
  assert.match(hooks, /!macro NSIS_HOOK_PREUNINSTALL[\s\S]*?Delete "\$INSTDIR\\\$\{MAPIO_PAWNIO_LOG\}"\s+!macroend/);
  assert.doesNotMatch(hooks, /-uninstall/i, "no uninstall switch may run PawnIO's uninstaller");
});
