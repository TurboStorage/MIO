// Run on a trusted multicast-capable network. No benchmark or file target is opened.
import { spawn } from "node:child_process";
import { once } from "node:events";
import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";

async function run(command, args, env = {}) {
  const child = spawn(command, args, {
    cwd: fileURLToPath(new URL("../src-tauri/", import.meta.url)),
    windowsHide: true,
    env: { ...process.env, ...env },
    stdio: ["ignore", "pipe", "inherit"],
  });
  let text = "";
  child.stdout.setEncoding("utf8").on("data", chunk => { text += chunk; });
  const [code] = await once(child, "close");
  if (code !== 0) throw Error(command + " failed (" + code + ")\n" + text.slice(-2000));
  return text;
}

async function build() {
  const messages = await run("cargo", ["test", "--release", "--locked", "--lib", "--no-run", "--message-format=json"]);
  for (const line of messages.trim().split("\n")) {
    const event = JSON.parse(line);
    if (event.reason === "compiler-artifact" && event.target.name === "mapio_lib" && event.profile.test && event.executable)
      return event.executable;
  }
  throw Error("Missing release test executable");
}

const binary = process.argv[2] ?? await build();
const safety = await run(binary, ["cell::tests::"]);
assert.match(safety, /test result: ok\. [1-9]/);
console.log(safety);
async function peer(role) {
  const text = await run(binary, ["--ignored", "--exact", "cell::tests::paired_discovery", "--nocapture"], { MAPIO_CELL_TEST_ROLE: role });
  console.log(text);
  if (role === "find") assert.match(text, /Cell found one host before local review/);
  const match = text.match(new RegExp("READY " + role + " ([0-9]+)"));
  assert.ok(match, "Missing confirmed countdown for " + role);
  return Number(match[1]);
}
const [host, guest] = await Promise.all([peer("host"), peer("find")]);
console.log("Confirmed countdown gap (ms)", Math.abs(host - guest));
