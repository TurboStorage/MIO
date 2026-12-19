import test from "node:test";
import assert from "node:assert/strict";
import { sha256TextDigest, verifySourceText, writeImportedEvidenceTransaction } from "../../src/charts/imported-evidence-store.ts";

class FakeDatabase {
  committed = { imports: null, sources: new Map() };
  fail = false;
  transactionCalls = 0;
  transaction(names, mode) {
    this.transactionCalls++;
    assert.deepEqual(names, ["imports", "raw-sources"]);
    assert.equal(mode, "readwrite");
    const pending = { imports: this.committed.imports, sources: new Map(this.committed.sources) };
    const stores = {
      imports: { put: (value) => { pending.imports = structuredClone(value); } },
      "raw-sources": {
        put: (value, key) => pending.sources.set(key, value),
        delete: (key) => pending.sources.delete(key),
        getAllKeys: () => {
          const request = { onsuccess: null, result: [] };
          queueMicrotask(() => { request.result = [...pending.sources.keys()]; request.onsuccess?.(); });
          return request;
        },
      },
    };
    const tx = {
      error: this.fail ? new Error("quota exceeded") : null,
      objectStore: (name) => stores[name],
      abort() { this.onabort?.(); },
    };
    setTimeout(() => {
      if (this.fail) tx.onerror?.();
      else { this.committed = pending; tx.oncomplete?.(); }
    }, 0);
    return tx;
  }
}

test("normalized import and original source are written in one durable transaction", async () => {
  const text = "{\"schema_version\":1}";
  const digest = await sha256TextDigest(text);
  assert.match(digest, /^sha256:[0-9a-f]{64}$/);
  assert.equal(await verifySourceText(digest, text), true);
  assert.equal(await verifySourceText(digest, `${text} `), false);
  const db = new FakeDatabase();
  await writeImportedEvidenceTransaction(db, [{ source_digest: digest, rows: [] }], [{ digest, text }]);
  assert.equal(db.transactionCalls, 1);
  assert.equal(db.committed.imports[0].source_digest, digest);
  assert.equal(db.committed.sources.get(digest), text);
  await writeImportedEvidenceTransaction(db, [], []);
  assert.equal(db.committed.sources.has(digest), false, "removing normalized evidence removes its unreferenced source object");
});

test("quota failure leaves the prior normalized and raw snapshot untouched", async () => {
  const db = new FakeDatabase();
  const oldDigest = `sha256:${"a".repeat(64)}`;
  const newDigest = `sha256:${"b".repeat(64)}`;
  db.committed = { imports: [{ source_digest: oldDigest }], sources: new Map([[oldDigest, "old source"]]) };
  db.fail = true;
  await assert.rejects(writeImportedEvidenceTransaction(db, [{ source_digest: newDigest }], [{ digest: newDigest, text: "new source" }]), /quota exceeded/);
  assert.deepEqual(db.committed.imports, [{ source_digest: oldDigest }]);
  assert.equal(db.committed.sources.get(oldDigest), "old source");
  assert.equal(db.committed.sources.has(newDigest), false);
});
