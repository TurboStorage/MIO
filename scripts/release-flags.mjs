import { homedir } from "node:os";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../", import.meta.url));
const paths = [[homedir(), "/user"], [process.env.CARGO_HOME, "/cargo"],
  [process.env.RUSTUP_HOME, "/rustup"], [root, "/src"], [process.env.CARGO_TARGET_DIR, "/build"]];
const flags = paths.filter(([p]) => p).map(([p, dest]) => "--remap-path-prefix=" + resolve(p) + "=" + dest);
process.stdout.write([process.env.CARGO_ENCODED_RUSTFLAGS, ...flags].filter(Boolean).join("\x1f"));
