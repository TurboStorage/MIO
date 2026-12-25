import { homedir } from "node:os";

// Spellings of the builder's home folder inside a program. A home shared by every machine, such as /root, names nobody.
export function privatePaths(program, home = homedir()) {
  const plain = home.replace(/[\\/]+$/, "");
  if (["", "/root"].includes(plain)) return [];
  // Both sides are folded as bytes, so letters outside ASCII compare alike; their other case is searched as well.
  const fold = bytes => bytes.toString("latin1").toLowerCase();
  const text = fold(program);
  // Windows also spells a long name as its first six letters, a tilde and a number.
  const cut = Math.max(plain.lastIndexOf("\\"), plain.lastIndexOf("/")) + 1;
  const name = plain.slice(cut), short = name.replace(/[ .]/g, "");
  const all = [plain, ...(plain.includes("\\") && (name.length > 8 || short !== name) ? [plain.slice(0, cut) + short.slice(0, 6) + "~"] : [])];
  return [...new Set(all.flatMap(home => [home, home.replaceAll("\\", "/"), home.replaceAll("\\", "\\\\")]))].filter(path =>
    [path, path.toLowerCase(), path.toUpperCase()].some(spelling =>
      ["utf8", "utf16le"].some(encoding => text.includes(fold(Buffer.from(spelling, encoding))))));
}
