import test from "node:test";
import assert from "node:assert/strict";
import { privatePaths } from "../private-paths.mjs";

const home = "C:\\Users\\builder";
test("a program that holds the builder's home folder is found in every spelling", () => {
  for (const text of ["C:\\Users\\builder\\.cargo\\x.c", "c:/users/Builder/.cargo/x.c", "C:\\\\Users\\\\builder\\\\x.c"]) {
    for (const encoding of ["utf8", "utf16le"]) {
      assert.equal(privatePaths(Buffer.concat([Buffer.from([0, 255, 1]), Buffer.from(text, encoding)]), home).length, 1, `${text} ${encoding}`);
    }
  }
});
test("other folders and a home that names nobody pass", () => {
  assert.deepEqual(privatePaths(Buffer.from("/user/.cargo C:\\Users\\Public"), home), []);
  assert.deepEqual(privatePaths(Buffer.from("/root/.cargo"), "/root"), []);
});
test("a home folder with letters outside ASCII is found in both cases", () => {
  const own = "C:\\Users\\J\u00d6rg\u0106";
  for (const text of [own, own.toLowerCase(), own.toUpperCase()]) for (const encoding of ["utf8", "utf16le"]) {
    assert.equal(privatePaths(Buffer.from(`x${text}\\a.c`, encoding), own).length, 1, `${text} ${encoding}`);
  }
});
test("the short Windows spelling of a long name is found", () => {
  assert.equal(privatePaths(Buffer.from("C:\\Users\\JOHNSM~1\\CARGO~1\\x.c"), "C:\\Users\\John Smithson").length, 1);
  assert.equal(privatePaths(Buffer.from("C:\\Users\\builder\\CARGO~1\\x.c"), home).length, 1);
  assert.deepEqual(privatePaths(Buffer.from("C:\\Users\\OTHERS~1\\x.c"), "C:\\Users\\John Smithson"), []);
});
